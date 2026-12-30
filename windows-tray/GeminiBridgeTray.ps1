#Requires -Version 5.1
<#
.SYNOPSIS
    Gemini Local Bridge - Windows System Tray Manual Handoff & Native Approval Helper.
.DESCRIPTION
    Zero-dependency Windows Forms tray utility for manual task handoff between
    Antigravity and Gemini, plus browser-free native local approval against the
    loopback control plane. All actions are strictly user-initiated. Never
    simulates pressing Enter to submit messages.
#>

Set-StrictMode -Version Latest
$ErrorActionPreference = 'SilentlyContinue'

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

[System.Windows.Forms.Application]::EnableVisualStyles()

# ---------------------------------------------------------------------------
# State Directory & File Paths
# ---------------------------------------------------------------------------
function Get-StateDir {
    $custom = $env:GEMINI_LOCAL_BRIDGE_STATE_DIR
    if (-not [string]::IsNullOrWhiteSpace($custom)) {
        return $custom.Trim()
    }
    return (Join-Path $env:USERPROFILE '.gemini-local-bridge')
}

$script:LoopbackHost = '127.0.0.1'
$script:StateDir = Get-StateDir
$script:HandoffFile = if (-not [string]::IsNullOrWhiteSpace($env:GEMINI_BRIDGE_HANDOFF_FILE)) {
    $env:GEMINI_BRIDGE_HANDOFF_FILE.Trim()
} else {
    Join-Path (Split-Path -Path $script:StateDir -Parent) '.gemini-bridge-handoff.json'
}
$script:ConfigFile = Join-Path $script:StateDir 'config.json'
$script:RuntimeFile = Join-Path $script:StateDir 'runtime.json'
$script:LastLoadedTimestamp = $null
$script:HasUnreadTask = $false
$script:LiveMode = $null
$script:PendingApprovals = @()
$script:RunningJobs = @()
$script:DismissedApprovalIds = @{}
$script:ApprovalForm = $null
$script:CurrentApprovalId = $null
$script:HandoffForm = $null
$script:LastShownHandoffKey = $null
$script:WShell = New-Object -ComObject WScript.Shell

# ---------------------------------------------------------------------------
# Data & Local Control Plane Helpers (loopback only)
# ---------------------------------------------------------------------------
function Get-ControlApiUrl {
    param([string]$Path)
    $port = Get-ControlPort
    return ('http://' + $script:LoopbackHost + ':' + $port + $Path)
}

function Read-JsonFile {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        return $null
    }
    try {
        $raw = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
        if ([string]::IsNullOrWhiteSpace($raw)) {
            return $null
        }
        return ($raw | ConvertFrom-Json)
    } catch {
        return $null
    }
}

function Get-Handoff {
    return (Read-JsonFile -Path $script:HandoffFile)
}

function Get-OptionalProperty {
    param(
        [object]$Object,
        [string]$Name
    )
    if ($null -eq $Object) { return $null }
    $prop = $Object.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

function Get-ControlPort {
    $rt = Read-JsonFile -Path $script:RuntimeFile
    $rtPort = Get-OptionalProperty -Object $rt -Name 'control_port'
    if ($null -ne $rtPort -and [int]$rtPort -gt 0) {
        return [int]$rtPort
    }
    $cfg = Read-JsonFile -Path $script:ConfigFile
    $cfgPort = Get-OptionalProperty -Object $cfg -Name 'control_port'
    if ($null -ne $cfgPort -and [int]$cfgPort -gt 0) {
        return [int]$cfgPort
    }
    return 47650
}

function Get-BridgeMode {
    if ($script:LiveMode -eq 'auto' -or $script:LiveMode -eq 'approval') {
        return $script:LiveMode
    }
    $cfg = Read-JsonFile -Path $script:ConfigFile
    $mode = Get-OptionalProperty -Object $cfg -Name 'mode'
    if ($mode -eq 'auto') {
        return 'auto'
    }
    return 'approval'
}

function Set-BridgeMode {
    param([ValidateSet('approval', 'auto')][string]$Mode)

    # 1. Prefer hot-reloading the running local Rust control plane (loopback).
    try {
        $uri = Get-ControlApiUrl -Path '/api/mode'
        $body = (@{ mode = $Mode } | ConvertTo-Json -Compress)
        $null = Invoke-RestMethod `
            -Uri $uri `
            -Method Post `
            -ContentType 'application/json' `
            -Body $body `
            -TimeoutSec 1
        $script:LiveMode = $Mode
        $label = if ($Mode -eq 'auto') { '自动放行模式 (auto)' } else { '审批模式 (approval)' }
        Show-TrayNotice -Title '策略模式已热切换' -Message "当前本机策略：$label" -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
        return
    } catch {
        # Fallback to editing config.json when the local service is not running.
    }

    $cfg = Read-JsonFile -Path $script:ConfigFile
    if ($null -eq $cfg) {
        Show-TrayNotice -Title 'Gemini Bridge' -Message '未找到 config.json，请先启动 gemini-local-bridge 初始化配置。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }
    if ($null -eq $cfg.PSObject.Properties['mode']) {
        $cfg | Add-Member -NotePropertyName 'mode' -NotePropertyValue $Mode
    } else {
        $cfg.mode = $Mode
    }
    try {
        $json = $cfg | ConvertTo-Json -Depth 16
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($script:ConfigFile, $json, $utf8NoBom)
        $script:LiveMode = $Mode
        $label = if ($Mode -eq 'auto') { '自动放行模式 (auto)' } else { '审批模式 (approval)' }
        Show-TrayNotice -Title '策略模式已切换' -Message "当前本机策略：$label" -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    } catch {
        Show-TrayNotice -Title '写入失败' -Message '无法更新 config.json，请检查文件权限。' -Icon ([System.Windows.Forms.ToolTipIcon]::Error)
    }
}

function Invoke-DecideApproval {
    param(
        [string]$ApprovalId,
        [ValidateSet('allow_once', 'allow_prefix', 'deny')][string]$Decision
    )
    if ([string]::IsNullOrWhiteSpace($ApprovalId)) { return }
    try {
        $uri = Get-ControlApiUrl -Path "/api/approvals/$ApprovalId/decide"
        $body = (@{ decision = $Decision } | ConvertTo-Json -Compress)
        $null = Invoke-RestMethod `
            -Uri $uri `
            -Method Post `
            -ContentType 'application/json' `
            -Body $body `
            -TimeoutSec 2
    } catch {
        $port = Get-ControlPort
        Show-TrayNotice -Title '审批提交失败' -Message "无法连接本机端口 $port，请确认 gemini-local-bridge 正在运行。" -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
    }

    $script:DismissedApprovalIds.Remove($ApprovalId)
    if ($script:CurrentApprovalId -eq $ApprovalId -and $null -ne $script:ApprovalForm) {
        $script:CurrentApprovalId = $null
        try { $script:ApprovalForm.Close() } catch {}
        $script:ApprovalForm = $null
    }
    Poll-BridgeState
}

function Invoke-StopJob {
    param([string]$JobId)
    if ([string]::IsNullOrWhiteSpace($JobId)) { return }
    try {
        $uri = Get-ControlApiUrl -Path "/api/jobs/$JobId/stop"
        $null = Invoke-RestMethod `
            -Uri $uri `
            -Method Post `
            -TimeoutSec 2
        Show-TrayNotice -Title '已发送停止指令' -Message "已请求终止作业 $JobId 进程树。" -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    } catch {
        $port = Get-ControlPort
        Show-TrayNotice -Title '停止作业失败' -Message "无法连接本机端口 $port。" -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
    }
    Poll-BridgeState
}

function Copy-TextToClipboard {
    param([string]$Text)
    if ([string]::IsNullOrEmpty($Text)) {
        return $false
    }
    for ($i = 0; $i -lt 5; $i++) {
        try {
            [System.Windows.Forms.Clipboard]::SetText($Text)
            return $true
        } catch {
            Start-Sleep -Milliseconds 50
        }
    }
    try {
        Set-Clipboard -Value $Text
        return $true
    } catch {
        return $false
    }
}

function Format-TrayTooltip {
    param([string]$Text)
    # Windows NotifyIcon.Text enforces a strict 63-character maximum.
    if ([string]::IsNullOrEmpty($Text)) {
        return 'Gemini Bridge'
    }
    if ($Text.Length -le 63) {
        return $Text
    }
    return ($Text.Substring(0, 60) + '...')
}

function Format-ShortText {
    param(
        [string]$Text,
        [int]$MaxLen = 42
    )
    if ([string]::IsNullOrEmpty($Text)) { return '' }
    $single = ($Text -replace "[\r\n]+", ' ').Trim()
    if ($single.Length -le $MaxLen) { return $single }
    return ($single.Substring(0, $MaxLen - 3) + '...')
}

# ---------------------------------------------------------------------------
# Tray Icon Generation (Zero External Asset Dependencies)
# ---------------------------------------------------------------------------
function New-TrayIcon {
    param(
        [bool]$Unread,
        [bool]$PendingApproval = $false
    )
    $bmp = New-Object System.Drawing.Bitmap(16, 16)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        $bgColor = if ($PendingApproval) {
            [System.Drawing.Color]::FromArgb(255, 220, 38, 38)
        } else {
            [System.Drawing.Color]::FromArgb(255, 37, 99, 235)
        }
        $bgBrush = New-Object System.Drawing.SolidBrush($bgColor)
        $g.FillEllipse($bgBrush, 1, 1, 14, 14)
        $bgBrush.Dispose()

        $font = New-Object System.Drawing.Font('Segoe UI', 7.5, [System.Drawing.FontStyle]::Bold)
        $textBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)
        $g.DrawString('G', $font, $textBrush, 3.0, 1.5)
        $font.Dispose()
        $textBrush.Dispose()

        if ($PendingApproval -or $Unread) {
            $dotBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 245, 158, 11))
            $g.FillEllipse($dotBrush, 10, 0, 6, 6)
            $dotBrush.Dispose()
        }

        $hIcon = $bmp.GetHicon()
        return [System.Drawing.Icon]::FromHandle($hIcon)
    } finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}

$script:IconNormal = New-TrayIcon -Unread $false -PendingApproval $false
$script:IconUnread = New-TrayIcon -Unread $true -PendingApproval $false
$script:IconApproval = New-TrayIcon -Unread $false -PendingApproval $true

# ---------------------------------------------------------------------------
# Tray Notification & Native Approval Dialog
# ---------------------------------------------------------------------------
$script:NotifyIcon = New-Object System.Windows.Forms.NotifyIcon
$script:NotifyIcon.Icon = $script:IconNormal
$script:NotifyIcon.Text = Format-TrayTooltip 'Gemini Bridge 人工交接与原生审批助手'
$script:NotifyIcon.Visible = $true

function Show-TrayNotice {
    param(
        [string]$Title,
        [string]$Message,
        [System.Windows.Forms.ToolTipIcon]$Icon = [System.Windows.Forms.ToolTipIcon]::Info
    )
    $script:NotifyIcon.BalloonTipTitle = $Title
    $script:NotifyIcon.BalloonTipText = $Message
    $script:NotifyIcon.BalloonTipIcon = $Icon
    $script:NotifyIcon.ShowBalloonTip(3500)
}

function Update-TrayAppearance {
    param([object]$Handoff = $null)
    if ($null -eq $Handoff) {
        $Handoff = Get-Handoff
    }
    $pendingCount = @($script:PendingApprovals).Count
    if ($pendingCount -gt 0) {
        $script:NotifyIcon.Icon = $script:IconApproval
        $script:NotifyIcon.Text = Format-TrayTooltip "待审 $pendingCount 条 | Gemini Bridge 原生审批"
        return
    }

    $script:NotifyIcon.Icon = if ($script:HasUnreadTask) { $script:IconUnread } else { $script:IconNormal }
    $title = Get-OptionalProperty -Object $Handoff -Name 'title'
    if ($script:HasUnreadTask -and -not [string]::IsNullOrWhiteSpace($title)) {
        $script:NotifyIcon.Text = Format-TrayTooltip "● 新任务：$title"
    } elseif (-not [string]::IsNullOrWhiteSpace($title)) {
        $script:NotifyIcon.Text = Format-TrayTooltip "Gemini Bridge - $title"
    } else {
        $script:NotifyIcon.Text = Format-TrayTooltip 'Gemini Bridge 人工交接与原生审批助手（绝不自动回车）'
    }
}

function Show-ApprovalDialog {
    param([object]$Item)
    if ($null -eq $Item) { return }
    $aprId = [string](Get-OptionalProperty -Object $Item -Name 'id')
    if ([string]::IsNullOrWhiteSpace($aprId)) { return }

    if ($null -ne $script:ApprovalForm -and -not $script:ApprovalForm.IsDisposed) {
        if ($script:CurrentApprovalId -eq $aprId) {
            return
        }
        try { $script:ApprovalForm.Close() } catch {}
    }

    $script:CurrentApprovalId = $aprId
    $risk = [string](Get-OptionalProperty -Object $Item -Name 'risk')
    $isHigh = ($risk -eq 'high')
    $action = [string](Get-OptionalProperty -Object $Item -Name 'action')
    $source = [string](Get-OptionalProperty -Object $Item -Name 'source')
    $cwd = [string](Get-OptionalProperty -Object $Item -Name 'cwd')
    $reason = [string](Get-OptionalProperty -Object $Item -Name 'reason')
    $command = [string](Get-OptionalProperty -Object $Item -Name 'command')
    $allowPrefix = [string](Get-OptionalProperty -Object $Item -Name 'allow_prefix')
    $totalPending = @($script:PendingApprovals).Count

    $form = New-Object System.Windows.Forms.Form
    $form.Text = if ($isHigh) { '⚠️ 高危命令 · 本地原生审批' } else { 'Gemini Bridge · 待审批操作' }
    $form.Size = New-Object System.Drawing.Size(480, 300)
    $form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::FixedDialog
    $form.MaximizeBox = $false
    $form.MinimizeBox = $false
    $form.TopMost = $true
    $form.StartPosition = [System.Windows.Forms.FormStartPosition]::CenterScreen
    $form.BackColor = [System.Drawing.Color]::FromArgb(24, 27, 34)
    $form.ForeColor = [System.Drawing.Color]::White

    $lblRisk = New-Object System.Windows.Forms.Label
    $lblRisk.Location = New-Object System.Drawing.Point(14, 12)
    $lblRisk.Size = New-Object System.Drawing.Size(440, 22)
    $lblRisk.Font = New-Object System.Drawing.Font('Segoe UI', 10.5, [System.Drawing.FontStyle]::Bold)
    $lblRisk.ForeColor = if ($isHigh) { [System.Drawing.Color]::FromArgb(248, 81, 73) } else { [System.Drawing.Color]::FromArgb(245, 158, 11) }
    $queueSuffix = if ($totalPending -gt 1) { "（队列共 $totalPending 条）" } else { '' }
    $lblRisk.Text = (if ($isHigh) { '⚠️ 高危命令需人工确认' } else { '待审批操作' }) + $queueSuffix
    $form.Controls.Add($lblRisk)

    $lblMeta = New-Object System.Windows.Forms.Label
    $lblMeta.Location = New-Object System.Drawing.Point(14, 38)
    $lblMeta.Size = New-Object System.Drawing.Size(440, 18)
    $lblMeta.Font = New-Object System.Drawing.Font('Segoe UI', 9)
    $lblMeta.Text = "动作：$action    来源：$source"
    $form.Controls.Add($lblMeta)

    $lblCwd = New-Object System.Windows.Forms.Label
    $lblCwd.Location = New-Object System.Drawing.Point(14, 58)
    $lblCwd.Size = New-Object System.Drawing.Size(440, 18)
    $lblCwd.Font = New-Object System.Drawing.Font('Segoe UI', 8.5)
    $lblCwd.ForeColor = [System.Drawing.Color]::FromArgb(180, 190, 200)
    $lblCwd.Text = "目录：$cwd"
    $form.Controls.Add($lblCwd)

    if (-not [string]::IsNullOrWhiteSpace($reason)) {
        $lblReason = New-Object System.Windows.Forms.Label
        $lblReason.Location = New-Object System.Drawing.Point(14, 76)
        $lblReason.Size = New-Object System.Drawing.Size(440, 18)
        $lblReason.Font = New-Object System.Drawing.Font('Segoe UI', 8.5)
        $lblReason.ForeColor = [System.Drawing.Color]::FromArgb(160, 170, 180)
        $lblReason.Text = "原因：$reason"
        $form.Controls.Add($lblReason)
    }

    $txtCmd = New-Object System.Windows.Forms.TextBox
    $txtCmd.Location = New-Object System.Drawing.Point(14, 98)
    $txtCmd.Size = New-Object System.Drawing.Size(436, 108)
    $txtCmd.Multiline = $true
    $txtCmd.ReadOnly = $true
    $txtCmd.ScrollBars = [System.Windows.Forms.ScrollBars]::Vertical
    $txtCmd.Font = New-Object System.Drawing.Font('Consolas', 9.5)
    $txtCmd.BackColor = [System.Drawing.Color]::FromArgb(13, 17, 23)
    $txtCmd.ForeColor = [System.Drawing.Color]::FromArgb(230, 237, 243)
    $txtCmd.Text = $command
    $form.Controls.Add($txtCmd)

    $hasPrefix = -not [string]::IsNullOrWhiteSpace($allowPrefix)

    $btnAllowOnce = New-Object System.Windows.Forms.Button
    $btnAllowOnce.Text = '允许一次'
    $btnAllowOnce.BackColor = [System.Drawing.Color]::FromArgb(46, 160, 67)
    $btnAllowOnce.ForeColor = [System.Drawing.Color]::White
    $btnAllowOnce.FlatStyle = [System.Windows.Forms.FlatStyle]::Flat
    $btnAllowOnce.Tag = $aprId
    $btnAllowOnce.Add_Click({
        param($sender, $e)
        Invoke-DecideApproval -ApprovalId ([string]$sender.Tag) -Decision 'allow_once'
    })

    $btnDeny = New-Object System.Windows.Forms.Button
    $btnDeny.Text = '拒绝'
    $btnDeny.BackColor = [System.Drawing.Color]::FromArgb(218, 54, 51)
    $btnDeny.ForeColor = [System.Drawing.Color]::White
    $btnDeny.FlatStyle = [System.Windows.Forms.FlatStyle]::Flat
    $btnDeny.Tag = $aprId
    $btnDeny.Add_Click({
        param($sender, $e)
        Invoke-DecideApproval -ApprovalId ([string]$sender.Tag) -Decision 'deny'
    })

    if ($hasPrefix) {
        $btnAllowOnce.Location = New-Object System.Drawing.Point(14, 218)
        $btnAllowOnce.Size = New-Object System.Drawing.Size(110, 32)

        $shortPrefix = Format-ShortText -Text $allowPrefix -MaxLen 16
        $btnAllowPrefix = New-Object System.Windows.Forms.Button
        $btnAllowPrefix.Text = "允许同类 ($shortPrefix)"
        $btnAllowPrefix.Location = New-Object System.Drawing.Point(132, 218)
        $btnAllowPrefix.Size = New-Object System.Drawing.Size(214, 32)
        $btnAllowPrefix.BackColor = [System.Drawing.Color]::FromArgb(31, 111, 235)
        $btnAllowPrefix.ForeColor = [System.Drawing.Color]::White
        $btnAllowPrefix.FlatStyle = [System.Windows.Forms.FlatStyle]::Flat
        $btnAllowPrefix.Tag = $aprId
        $btnAllowPrefix.Add_Click({
            param($sender, $e)
            Invoke-DecideApproval -ApprovalId ([string]$sender.Tag) -Decision 'allow_prefix'
        })
        $form.Controls.Add($btnAllowPrefix)

        $btnDeny.Location = New-Object System.Drawing.Point(354, 218)
        $btnDeny.Size = New-Object System.Drawing.Size(96, 32)
    } else {
        $btnAllowOnce.Location = New-Object System.Drawing.Point(14, 218)
        $btnAllowOnce.Size = New-Object System.Drawing.Size(212, 32)
        $btnDeny.Location = New-Object System.Drawing.Point(238, 218)
        $btnDeny.Size = New-Object System.Drawing.Size(212, 32)
    }

    $form.Controls.Add($btnAllowOnce)
    $form.Controls.Add($btnDeny)

    $form.Tag = $aprId
    $form.Add_FormClosed({
        param($sender, $e)
        $closedId = [string]$sender.Tag
        if ($script:CurrentApprovalId -eq $closedId) {
            $script:DismissedApprovalIds[$closedId] = $true
            $script:CurrentApprovalId = $null
            $script:ApprovalForm = $null
        }
    })

    $script:ApprovalForm = $form
    $form.Show()
}

function Poll-BridgeState {
    $state = $null
    try {
        $uri = Get-ControlApiUrl -Path '/api/state'
        $state = Invoke-RestMethod -Uri $uri -Method Get -TimeoutSec 1
    } catch {
        return
    }
    if ($null -eq $state) { return }

    $cfg = Get-OptionalProperty -Object $state -Name 'config'
    $mode = Get-OptionalProperty -Object $cfg -Name 'mode'
    if ($mode -eq 'auto' -or $mode -eq 'approval') {
        $script:LiveMode = $mode
    }

    $allApprovals = @(Get-OptionalProperty -Object $state -Name 'approvals')
    $pending = @($allApprovals | Where-Object { (Get-OptionalProperty -Object $_ -Name 'status') -eq 'pending' })
    $script:PendingApprovals = $pending

    $allJobs = @(Get-OptionalProperty -Object $state -Name 'jobs')
    $script:RunningJobs = @($allJobs | Where-Object { (Get-OptionalProperty -Object $_ -Name 'status') -eq 'running' })

    $pendingIdSet = @{}
    foreach ($p in $pending) {
        $pidVal = [string](Get-OptionalProperty -Object $p -Name 'id')
        if (-not [string]::IsNullOrWhiteSpace($pidVal)) {
            $pendingIdSet[$pidVal] = $true
        }
    }
    $staleDismissed = @($script:DismissedApprovalIds.Keys | Where-Object { -not $pendingIdSet.ContainsKey($_) })
    foreach ($k in $staleDismissed) {
        $script:DismissedApprovalIds.Remove($k)
    }

    if ($null -ne $script:CurrentApprovalId -and -not $pendingIdSet.ContainsKey($script:CurrentApprovalId)) {
        $script:CurrentApprovalId = $null
        if ($null -ne $script:ApprovalForm -and -not $script:ApprovalForm.IsDisposed) {
            try { $script:ApprovalForm.Close() } catch {}
        }
        $script:ApprovalForm = $null
    }

    if ($null -eq $script:ApprovalForm -or $script:ApprovalForm.IsDisposed) {
        $nextItem = $pending | Where-Object {
            $id = [string](Get-OptionalProperty -Object $_ -Name 'id')
            -not $script:DismissedApprovalIds.ContainsKey($id)
        } | Select-Object -First 1
        if ($null -ne $nextItem) {
            Show-ApprovalDialog -Item $nextItem
        }
    }

    Update-TrayAppearance
}

# ---------------------------------------------------------------------------
# Window Activation Helpers (NEVER sends Enter)
# ---------------------------------------------------------------------------
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class BridgeWin32 {
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
    [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

    public static bool ForceForeground(IntPtr targetHwnd) {
        if (targetHwnd == IntPtr.Zero) return false;
        if (IsIconic(targetHwnd)) {
            ShowWindowAsync(targetHwnd, 9);
            System.Threading.Thread.Sleep(120);
        }
        uint curThread = GetCurrentThreadId();
        uint dummy;
        uint targetThread = GetWindowThreadProcessId(targetHwnd, out dummy);

        for (int attempt = 0; attempt < 6; attempt++) {
            IntPtr fg = GetForegroundWindow();
            if (fg == targetHwnd) return true;
            uint fgThread = (fg != IntPtr.Zero) ? GetWindowThreadProcessId(fg, out dummy) : 0;

            if (fgThread != 0 && fgThread != curThread) AttachThreadInput(curThread, fgThread, true);
            if (targetThread != 0 && targetThread != curThread) AttachThreadInput(curThread, targetThread, true);
            try {
                BringWindowToTop(targetHwnd);
                SetForegroundWindow(targetHwnd);
            } finally {
                if (targetThread != 0 && targetThread != curThread) AttachThreadInput(curThread, targetThread, false);
                if (fgThread != 0 && fgThread != curThread) AttachThreadInput(curThread, fgThread, false);
            }
            if (GetForegroundWindow() == targetHwnd) return true;
            System.Threading.Thread.Sleep(80);
        }
        return GetForegroundWindow() == targetHwnd;
    }

    public static void SendCtrlV() {
        keybd_event(0x11, 0, 0, UIntPtr.Zero); // Ctrl down
        keybd_event(0x56, 0, 0, UIntPtr.Zero); // V down
        System.Threading.Thread.Sleep(30);
        keybd_event(0x56, 0, 2, UIntPtr.Zero); // V up
        keybd_event(0x11, 0, 2, UIntPtr.Zero); // Ctrl up
    }

    public static void SendCtrlShiftO() {
        keybd_event(0x11, 0, 0, UIntPtr.Zero); // Ctrl down
        keybd_event(0x10, 0, 0, UIntPtr.Zero); // Shift down
        keybd_event(0x4F, 0, 0, UIntPtr.Zero); // O down
        System.Threading.Thread.Sleep(30);
        keybd_event(0x4F, 0, 2, UIntPtr.Zero); // O up
        keybd_event(0x10, 0, 2, UIntPtr.Zero); // Shift up
        keybd_event(0x11, 0, 2, UIntPtr.Zero); // Ctrl up
    }
}
"@ -ErrorAction SilentlyContinue

function Invoke-ActivateWindowByKeyword {
    param(
        [string]$Keyword,
        [string]$ProcessName = '',
        [string[]]$ExcludeProcessNames = @()
    )
    $procs = Get-Process | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }
    $matched = $null
    if (-not [string]::IsNullOrWhiteSpace($ProcessName)) {
        $matched = $procs | Where-Object { $_.ProcessName -ieq $ProcessName } | Select-Object -First 1
    }
    if ($null -eq $matched) {
        $matched = $procs | Where-Object {
            -not [string]::IsNullOrWhiteSpace($_.MainWindowTitle) -and
            $_.MainWindowTitle -like "*$Keyword*" -and
            ($ExcludeProcessNames -notcontains $_.ProcessName)
        } | Select-Object -First 1
    }

    if ($null -ne $matched) {
        try {
            $hwnd = $matched.MainWindowHandle
            if ([BridgeWin32]::ForceForeground($hwnd)) {
                return $true
            }
            if ($script:WShell.AppActivate($matched.Id)) {
                Start-Sleep -Milliseconds 120
                return ([BridgeWin32]::GetForegroundWindow() -eq $hwnd)
            }
        } catch {}
    }

    return $false
}

function Set-HandoffIdle {
    $handoff = Get-Handoff
    if ($null -eq $handoff) { return }
    try {
        if ($null -eq $handoff.PSObject.Properties['direction']) {
            $handoff | Add-Member -NotePropertyName 'direction' -NotePropertyValue 'idle' -Force
        } else {
            $handoff.direction = 'idle'
        }
        $json = $handoff | ConvertTo-Json -Depth 10
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($script:HandoffFile, $json, $utf8NoBom)
    } catch {}
}

function Hide-HandoffPopup {
    if ($null -ne $script:HandoffForm -and -not $script:HandoffForm.IsDisposed) {
        try {
            $script:HandoffForm.Close()
            $script:HandoffForm.Dispose()
        } catch {}
    }
    $script:HandoffForm = $null
}

function Show-HandoffPopup {
    param(
        [string]$Label,
        [string]$Subtitle,
        [System.Drawing.Color]$AccentColor,
        [scriptblock]$OnAction
    )
    Hide-HandoffPopup

    $form = New-Object System.Windows.Forms.Form
    $form.Size = New-Object System.Drawing.Size(420, 108)
    $form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
    $form.StartPosition = [System.Windows.Forms.FormStartPosition]::CenterScreen
    $form.TopMost = $true
    $form.ShowInTaskbar = $false
    $form.BackColor = [System.Drawing.Color]::FromArgb(26, 30, 38)
    $form.Add_Paint({
        param($s, $e)
        $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(90, 255, 255, 255), 1.5)
        $e.Graphics.DrawRectangle($pen, 1, 1, ($s.Width - 3), ($s.Height - 3))
        $pen.Dispose()
    })

    $btnAction = New-Object System.Windows.Forms.Button
    $btnAction.Text = $Label
    $btnAction.Location = New-Object System.Drawing.Point(34, 14)
    $btnAction.Size = New-Object System.Drawing.Size(352, 44)
    $btnAction.FlatStyle = [System.Windows.Forms.FlatStyle]::Flat
    $btnAction.FlatAppearance.BorderSize = 0
    $btnAction.FlatAppearance.MouseOverBackColor = [System.Drawing.Color]::FromArgb(42, 48, 60)
    $btnAction.BackColor = [System.Drawing.Color]::FromArgb(26, 30, 38)
    $btnAction.ForeColor = $AccentColor
    $btnAction.Font = New-Object System.Drawing.Font('Microsoft YaHei UI', 14.5, [System.Drawing.FontStyle]::Bold)
    $btnAction.Cursor = [System.Windows.Forms.Cursors]::Hand
    $btnAction.Add_Click({
        & $OnAction
    }.GetNewClosure())
    $form.Controls.Add($btnAction)

    $lblSub = New-Object System.Windows.Forms.Label
    $lblSub.Text = $Subtitle
    $lblSub.Location = New-Object System.Drawing.Point(18, 62)
    $lblSub.Size = New-Object System.Drawing.Size(384, 36)
    $lblSub.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
    $lblSub.AutoEllipsis = $true
    $lblSub.ForeColor = [System.Drawing.Color]::FromArgb(190, 198, 210)
    $lblSub.Font = New-Object System.Drawing.Font('Microsoft YaHei UI', 9)
    $form.Controls.Add($lblSub)

    $btnClose = New-Object System.Windows.Forms.Button
    $btnClose.Text = '×'
    $btnClose.Location = New-Object System.Drawing.Point(388, 8)
    $btnClose.Size = New-Object System.Drawing.Size(24, 24)
    $btnClose.FlatStyle = [System.Windows.Forms.FlatStyle]::Flat
    $btnClose.FlatAppearance.BorderSize = 0
    $btnClose.BackColor = [System.Drawing.Color]::FromArgb(26, 30, 38)
    $btnClose.ForeColor = [System.Drawing.Color]::FromArgb(170, 178, 190)
    $btnClose.Font = New-Object System.Drawing.Font('Segoe UI', 11, [System.Drawing.FontStyle]::Bold)
    $btnClose.Cursor = [System.Windows.Forms.Cursors]::Hand
    $btnClose.Add_Click({
        Hide-HandoffPopup
        Set-HandoffIdle
    })
    $form.Controls.Add($btnClose)

    $script:HandoffForm = $form
    $form.Show()
}

function Invoke-SendToGemini {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        Hide-HandoffPopup
        Show-TrayNotice -Title 'Gemini Bridge' -Message '当前暂无待交接任务。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }
    $prompt = Get-OptionalProperty -Object $handoff -Name 'gemini_prompt'
    if ([string]::IsNullOrWhiteSpace($prompt)) {
        Hide-HandoffPopup
        Show-TrayNotice -Title 'Gemini Bridge' -Message 'handoff.json 中缺少 gemini_prompt 字段。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }

    $script:HasUnreadTask = $false
    Set-HandoffIdle
    Update-TrayAppearance -Handoff $handoff
    [void](Copy-TextToClipboard -Text $prompt)

    # Activate target BEFORE closing our foreground popup so Windows allows SetForegroundWindow.
    $activated = Invoke-ActivateWindowByKeyword -Keyword 'Gemini' -ProcessName 'Gemini' -ExcludeProcessNames @('Antigravity', 'Code', 'Cursor', 'Windsurf', 'WindowsTerminal')
    Hide-HandoffPopup
    # Human-initiated draft helper ONLY: Ctrl+Shift+O / Ctrl+V, NEVER sends Enter.
    if ($activated) {
        Start-Sleep -Milliseconds 300
        [BridgeWin32]::SendCtrlShiftO()
        Start-Sleep -Milliseconds 450
        [BridgeWin32]::SendCtrlV()
    } else {
        Show-TrayNotice -Title '已复制到剪贴板' -Message '未能切到 Gemini 窗口。任务提示词已复制，请手动切到 Gemini 按 Ctrl+V 粘贴并回车。' -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    }
}

function Invoke-SendToAntigravity {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        Hide-HandoffPopup
        Show-TrayNotice -Title 'Gemini Bridge' -Message '当前暂无待交接任务。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }
    $prompt = Get-OptionalProperty -Object $handoff -Name 'verify_prompt'
    if ([string]::IsNullOrWhiteSpace($prompt)) {
        Hide-HandoffPopup
        Show-TrayNotice -Title 'Gemini Bridge' -Message 'handoff.json 中缺少 verify_prompt 字段。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }

    $script:HasUnreadTask = $false
    Set-HandoffIdle
    Update-TrayAppearance -Handoff $handoff
    [void](Copy-TextToClipboard -Text $prompt)

    $activated = Invoke-ActivateWindowByKeyword -Keyword 'Antigravity' -ProcessName 'Antigravity'
    Hide-HandoffPopup
    # Human-initiated draft helper ONLY: Ctrl+V only, NEVER sends Enter.
    if ($activated) {
        Start-Sleep -Milliseconds 300
        [BridgeWin32]::SendCtrlV()
    } else {
        Show-TrayNotice -Title '已复制到剪贴板' -Message '未能切到 Antigravity 窗口。验收提示词已复制，请手动切到 Antigravity 按 Ctrl+V 粘贴并回车。' -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    }
}

function Resolve-WindowsPath {
    param([string]$PathText)
    if ([string]::IsNullOrWhiteSpace($PathText)) { return $PathText }
    if ($PathText -match '^/mnt/([a-zA-Z])/(.*)$') {
        return ($Matches[1].ToUpper() + ':\' + ($Matches[2] -replace '/', '\'))
    }
    if ($PathText.StartsWith('/') -and ($script:StateDir -match '^(\\\\wsl(?:\.localhost|\$)\\[^\\]+)')) {
        return ($Matches[1] + ($PathText -replace '/', '\'))
    }
    return $PathText
}

function Invoke-OpenTaskFile {
    $handoff = Get-Handoff
    $taskFile = Resolve-WindowsPath -PathText (Get-OptionalProperty -Object $handoff -Name 'task_file')
    if (-not [string]::IsNullOrWhiteSpace($taskFile) -and (Test-Path -LiteralPath $taskFile)) {
        Start-Process -FilePath $taskFile
    } else {
        Show-TrayNotice -Title 'Gemini Bridge' -Message '任务单文件不存在或未配置。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
    }
}

function Invoke-ToggleMode {
    $current = Get-BridgeMode
    $next = if ($current -eq 'auto') { 'approval' } else { 'auto' }
    Set-BridgeMode -Mode $next
}

# ---------------------------------------------------------------------------
# Context Menu (Rebuilt on every Opening event)
# ---------------------------------------------------------------------------
$script:ContextMenu = New-Object System.Windows.Forms.ContextMenuStrip

function Rebuild-ContextMenu {
    $script:ContextMenu.Items.Clear()
    $handoff = Get-Handoff
    $mode = Get-BridgeMode

    # 0. Pending Approvals Section (native browser-free approval)
    $pending = @($script:PendingApprovals)
    if ($pending.Count -gt 0) {
        $aprHeader = New-Object System.Windows.Forms.ToolStripMenuItem("待审批操作（$($pending.Count)）")
        $aprHeader.Enabled = $false
        [void]$script:ContextMenu.Items.Add($aprHeader)

        foreach ($item in $pending) {
            $aprId = [string](Get-OptionalProperty -Object $item -Name 'id')
            $risk = [string](Get-OptionalProperty -Object $item -Name 'risk')
            $action = [string](Get-OptionalProperty -Object $item -Name 'action')
            $cmd = [string](Get-OptionalProperty -Object $item -Name 'command')
            $allowPrefix = [string](Get-OptionalProperty -Object $item -Name 'allow_prefix')
            $tagLabel = if ($risk -eq 'high') { '[高危] ' } else { '' }
            $summary = "$tagLabel${action}: $(Format-ShortText -Text $cmd -MaxLen 38)"

            $aprItem = New-Object System.Windows.Forms.ToolStripMenuItem($summary)

            $miOnce = New-Object System.Windows.Forms.ToolStripMenuItem('允许一次')
            $miOnce.Tag = $aprId
            $miOnce.Add_Click({ param($s, $e) Invoke-DecideApproval -ApprovalId ([string]$s.Tag) -Decision 'allow_once' })
            [void]$aprItem.DropDownItems.Add($miOnce)

            if (-not [string]::IsNullOrWhiteSpace($allowPrefix)) {
                $miPrefix = New-Object System.Windows.Forms.ToolStripMenuItem("允许同类 ($allowPrefix)")
                $miPrefix.Tag = $aprId
                $miPrefix.Add_Click({ param($s, $e) Invoke-DecideApproval -ApprovalId ([string]$s.Tag) -Decision 'allow_prefix' })
                [void]$aprItem.DropDownItems.Add($miPrefix)
            }

            $miDeny = New-Object System.Windows.Forms.ToolStripMenuItem('拒绝')
            $miDeny.Tag = $aprId
            $miDeny.Add_Click({ param($s, $e) Invoke-DecideApproval -ApprovalId ([string]$s.Tag) -Decision 'deny' })
            [void]$aprItem.DropDownItems.Add($miDeny)

            [void]$aprItem.DropDownItems.Add((New-Object System.Windows.Forms.ToolStripSeparator))

            $miPopup = New-Object System.Windows.Forms.ToolStripMenuItem('弹出审批详情窗口')
            $miPopup.Tag = $item
            $miPopup.Add_Click({
                param($s, $e)
                $it = $s.Tag
                $id = [string](Get-OptionalProperty -Object $it -Name 'id')
                $script:DismissedApprovalIds.Remove($id)
                Show-ApprovalDialog -Item $it
            })
            [void]$aprItem.DropDownItems.Add($miPopup)

            [void]$script:ContextMenu.Items.Add($aprItem)
        }
        [void]$script:ContextMenu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))
    }

    # Running Shell Jobs Section
    $running = @($script:RunningJobs)
    if ($running.Count -gt 0) {
        $jobHeader = New-Object System.Windows.Forms.ToolStripMenuItem("运行中的 Shell 作业（$($running.Count)）")
        $jobHeader.Enabled = $false
        [void]$script:ContextMenu.Items.Add($jobHeader)

        foreach ($job in $running) {
            $jid = [string](Get-OptionalProperty -Object $job -Name 'job_id')
            $jcmd = [string](Get-OptionalProperty -Object $job -Name 'command')
            $jMenu = New-Object System.Windows.Forms.ToolStripMenuItem("▶ $(Format-ShortText -Text $jcmd -MaxLen 38)")
            $miStop = New-Object System.Windows.Forms.ToolStripMenuItem("停止进程树 ($jid)")
            $miStop.Tag = $jid
            $miStop.Add_Click({ param($s, $e) Invoke-StopJob -JobId ([string]$s.Tag) })
            [void]$jMenu.DropDownItems.Add($miStop)
            [void]$script:ContextMenu.Items.Add($jMenu)
        }
        [void]$script:ContextMenu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))
    }

    $title = Get-OptionalProperty -Object $handoff -Name 'title'
    $projectDir = Get-OptionalProperty -Object $handoff -Name 'project_dir'
    $taskFile = Get-OptionalProperty -Object $handoff -Name 'task_file'

    # 1. Current task title & project directory (read-only)
    $headerText = if (-not [string]::IsNullOrWhiteSpace($title)) { "当前任务：$title" } else { '当前暂无待交接任务' }
    $headerItem = New-Object System.Windows.Forms.ToolStripMenuItem($headerText)
    $headerItem.Enabled = $false
    [void]$script:ContextMenu.Items.Add($headerItem)

    if (-not [string]::IsNullOrWhiteSpace($projectDir)) {
        $dirItem = New-Object System.Windows.Forms.ToolStripMenuItem("目录：$projectDir")
        $dirItem.Enabled = $false
        [void]$script:ContextMenu.Items.Add($dirItem)
    }

    [void]$script:ContextMenu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))

    # 2. Send to Gemini (New chat + Paste, manual Enter)
    $toGeminiItem = New-Object System.Windows.Forms.ToolStripMenuItem('发送到 Gemini（新对话并粘贴，手动回车）')
    $toGeminiItem.Enabled = ($null -ne $handoff)
    $toGeminiItem.Add_Click({ Invoke-SendToGemini })
    [void]$script:ContextMenu.Items.Add($toGeminiItem)

    # 3. Notify Antigravity to verify (Paste to input box, manual Enter)
    $toAntiItem = New-Object System.Windows.Forms.ToolStripMenuItem('通知 Antigravity 验收（粘贴到输入框，手动回车）')
    $toAntiItem.Enabled = ($null -ne $handoff)
    $toAntiItem.Add_Click({ Invoke-SendToAntigravity })
    [void]$script:ContextMenu.Items.Add($toAntiItem)

    [void]$script:ContextMenu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))

    # 4. Open task_file if it exists
    if (-not [string]::IsNullOrWhiteSpace($taskFile) -and (Test-Path -LiteralPath $taskFile)) {
        $openTaskItem = New-Object System.Windows.Forms.ToolStripMenuItem('打开任务单文件')
        $openTaskItem.Add_Click({ Invoke-OpenTaskFile })
        [void]$script:ContextMenu.Items.Add($openTaskItem)
    }

    # 5. Strategy mode indicator & toggle
    $modeLabel = if ($mode -eq 'auto') { '自动放行模式' } else { '审批模式' }
    $modeStatusItem = New-Object System.Windows.Forms.ToolStripMenuItem("本机策略：$modeLabel")
    $modeStatusItem.Enabled = $false
    [void]$script:ContextMenu.Items.Add($modeStatusItem)

    $toggleText = if ($mode -eq 'auto') { '切换为：审批模式（推荐）' } else { '切换为：自动放行模式' }
    $toggleItem = New-Object System.Windows.Forms.ToolStripMenuItem($toggleText)
    $toggleItem.Add_Click({ Invoke-ToggleMode })
    [void]$script:ContextMenu.Items.Add($toggleItem)

    [void]$script:ContextMenu.Items.Add((New-Object System.Windows.Forms.ToolStripSeparator))

    # 6. Exit
    $exitItem = New-Object System.Windows.Forms.ToolStripMenuItem('退出 Gemini Bridge 助手')
    $exitItem.Add_Click({
        $script:PollTimer.Stop()
        $script:PollTimer.Dispose()
        if ($null -ne $script:ApprovalForm -and -not $script:ApprovalForm.IsDisposed) {
            try { $script:ApprovalForm.Close() } catch {}
        }
        Hide-HandoffPopup
        $script:NotifyIcon.Visible = $false
        $script:NotifyIcon.Dispose()
        [System.Windows.Forms.Application]::Exit()
    })
    [void]$script:ContextMenu.Items.Add($exitItem)
}

$script:ContextMenu.Add_Opening({ Rebuild-ContextMenu })
$script:NotifyIcon.ContextMenuStrip = $script:ContextMenu

# ---------------------------------------------------------------------------
# Polling Timer (1s interval for handoff.json + loopback /api/state)
# ---------------------------------------------------------------------------
function Test-NewHandoff {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        return
    }
    $dirRaw = Get-OptionalProperty -Object $handoff -Name 'direction'
    $dir = if ([string]::IsNullOrWhiteSpace([string]$dirRaw)) { 'idle' } else { ([string]$dirRaw).Trim() }
    $updatedAt = Get-OptionalProperty -Object $handoff -Name 'updated_at'
    $title = [string](Get-OptionalProperty -Object $handoff -Name 'title')
    $ts = if (-not [string]::IsNullOrWhiteSpace([string]$updatedAt)) { [string]$updatedAt } else { $title }

    if ($dir -eq 'idle') {
        Hide-HandoffPopup
        return
    }

    if ([string]::IsNullOrWhiteSpace($ts)) {
        return
    }

    $key = "$dir|$ts"
    if ($key -eq $script:LastShownHandoffKey) {
        return
    }
    $script:LastShownHandoffKey = $key
    $script:LastLoadedTimestamp = $ts
    $script:HasUnreadTask = $true
    Update-TrayAppearance -Handoff $handoff

    if ($dir -eq 'to_gemini') {
        Show-HandoffPopup -Label '《=  发给 Gemini' -Subtitle "$title（点击粘贴，手动回车）" -AccentColor ([System.Drawing.Color]::FromArgb(56, 189, 248)) -OnAction { Invoke-SendToGemini }
    } elseif ($dir -eq 'to_antigravity') {
        Show-HandoffPopup -Label '贴回 Antigravity  =》' -Subtitle "$title（点击粘贴验收，手动回车）" -AccentColor ([System.Drawing.Color]::FromArgb(74, 222, 128)) -OnAction { Invoke-SendToAntigravity }
    }
}

$script:PollTimer = New-Object System.Windows.Forms.Timer
$script:PollTimer.Interval = 1000
$script:PollTimer.Add_Tick({
    Test-NewHandoff
    Poll-BridgeState
})
$script:PollTimer.Start()

Test-NewHandoff
Poll-BridgeState
Update-TrayAppearance

# Keep WinForms message loop alive without showing a window.
[System.Windows.Forms.Application]::Run()
