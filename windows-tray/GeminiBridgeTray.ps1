#Requires -Version 5.1
<#
.SYNOPSIS
    Gemini Local Bridge - Windows System Tray Manual Handoff Helper.
.DESCRIPTION
    Zero-dependency Windows Forms tray utility for manual task handoff between
    Antigravity and Gemini. All actions are strictly user-initiated via tray
    menu clicks. Never simulates pressing Enter to submit messages.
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

$script:StateDir = Get-StateDir
$script:HandoffFile = Join-Path $script:StateDir 'handoff.json'
$script:ConfigFile = Join-Path $script:StateDir 'config.json'
$script:LastLoadedTimestamp = $null
$script:HasUnreadTask = $false
$script:WShell = New-Object -ComObject WScript.Shell

# ---------------------------------------------------------------------------
# Data Helpers
# ---------------------------------------------------------------------------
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

function Get-BridgeMode {
    $cfg = Read-JsonFile -Path $script:ConfigFile
    $mode = Get-OptionalProperty -Object $cfg -Name 'mode'
    if ($mode -eq 'auto') {
        return 'auto'
    }
    return 'approval'
}

function Set-BridgeMode {
    param([ValidateSet('approval', 'auto')][string]$Mode)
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
        $label = if ($Mode -eq 'auto') { '自动放行模式 (auto)' } else { '审批模式 (approval)' }
        Show-TrayNotice -Title '策略模式已切换' -Message "当前本机策略：$label" -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    } catch {
        Show-TrayNotice -Title '写入失败' -Message '无法更新 config.json，请检查文件权限。' -Icon ([System.Windows.Forms.ToolTipIcon]::Error)
    }
}

function Copy-TextToClipboard {
    param([string]$Text)
    if ([string]::IsNullOrEmpty($Text)) {
        return $false
    }
    try {
        [System.Windows.Forms.Clipboard]::SetText($Text)
        return $true
    } catch {
        try {
            Set-Clipboard -Value $Text
            return $true
        } catch {
            return $false
        }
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

# ---------------------------------------------------------------------------
# Tray Icon Generation (Zero External Asset Dependencies)
# ---------------------------------------------------------------------------
function New-TrayIcon {
    param([bool]$Unread)
    $bmp = New-Object System.Drawing.Bitmap(16, 16)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.Clear([System.Drawing.Color]::Transparent)

        $bgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 37, 99, 235))
        $g.FillEllipse($bgBrush, 1, 1, 14, 14)
        $bgBrush.Dispose()

        $font = New-Object System.Drawing.Font('Segoe UI', 7.5, [System.Drawing.FontStyle]::Bold)
        $textBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)
        $g.DrawString('G', $font, $textBrush, 3.0, 1.5)
        $font.Dispose()
        $textBrush.Dispose()

        if ($Unread) {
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

$script:IconNormal = New-TrayIcon -Unread $false
$script:IconUnread = New-TrayIcon -Unread $true

# ---------------------------------------------------------------------------
# Tray Notification & Window Activation (NEVER sends Enter)
# ---------------------------------------------------------------------------
$script:NotifyIcon = New-Object System.Windows.Forms.NotifyIcon
$script:NotifyIcon.Icon = $script:IconNormal
$script:NotifyIcon.Text = Format-TrayTooltip 'Gemini Bridge 人工交接助手（手动回车）'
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
    $script:NotifyIcon.Icon = if ($script:HasUnreadTask) { $script:IconUnread } else { $script:IconNormal }
    $title = Get-OptionalProperty -Object $Handoff -Name 'title'
    if ($script:HasUnreadTask -and -not [string]::IsNullOrWhiteSpace($title)) {
        $script:NotifyIcon.Text = Format-TrayTooltip "● 新任务：$title"
    } elseif (-not [string]::IsNullOrWhiteSpace($title)) {
        $script:NotifyIcon.Text = Format-TrayTooltip "Gemini Bridge - $title"
    } else {
        $script:NotifyIcon.Text = Format-TrayTooltip 'Gemini Bridge 人工交接助手（点击操作，绝不自动回车）'
    }
}

function Invoke-ActivateWindowByKeyword {
    param([string]$Keyword)
    # 1. Try matching an existing top-level window by title substring via Process ID.
    $matched = Get-Process | Where-Object {
        $_.MainWindowHandle -ne [IntPtr]::Zero -and
        -not [string]::IsNullOrWhiteSpace($_.MainWindowTitle) -and
        $_.MainWindowTitle -like "*$Keyword*"
    } | Select-Object -First 1

    if ($null -ne $matched) {
        try {
            if ($script:WShell.AppActivate($matched.Id)) {
                return $true
            }
        } catch {}
    }

    # 2. Fallback to WScript.Shell AppActivate by title prefix.
    try {
        if ($script:WShell.AppActivate($Keyword)) {
            return $true
        }
    } catch {}

    return $false
}

function Invoke-SendToGemini {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        Show-TrayNotice -Title 'Gemini Bridge' -Message '当前暂无待交接任务。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }
    $prompt = Get-OptionalProperty -Object $handoff -Name 'gemini_prompt'
    if ([string]::IsNullOrWhiteSpace($prompt)) {
        Show-TrayNotice -Title 'Gemini Bridge' -Message 'handoff.json 中缺少 gemini_prompt 字段。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }

    $script:HasUnreadTask = $false
    Update-TrayAppearance -Handoff $handoff
    [void](Copy-TextToClipboard -Text $prompt)

    # Human-initiated draft helper ONLY: Ctrl+N and Ctrl+V, NEVER sends Enter.
    if (Invoke-ActivateWindowByKeyword -Keyword 'Gemini') {
        Start-Sleep -Milliseconds 350
        $script:WShell.SendKeys('^n')
        Start-Sleep -Milliseconds 450
        $script:WShell.SendKeys('^v')
    } else {
        Show-TrayNotice -Title '已复制到剪贴板' -Message '未找到标题包含 Gemini 的窗口。任务提示词已复制，请手动切到 Gemini 粘贴并回车。' -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    }
}

function Invoke-SendToAntigravity {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        Show-TrayNotice -Title 'Gemini Bridge' -Message '当前暂无待交接任务。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }
    $prompt = Get-OptionalProperty -Object $handoff -Name 'verify_prompt'
    if ([string]::IsNullOrWhiteSpace($prompt)) {
        Show-TrayNotice -Title 'Gemini Bridge' -Message 'handoff.json 中缺少 verify_prompt 字段。' -Icon ([System.Windows.Forms.ToolTipIcon]::Warning)
        return
    }

    [void](Copy-TextToClipboard -Text $prompt)

    # Human-initiated draft helper ONLY: Ctrl+V only, NEVER sends Enter.
    if (Invoke-ActivateWindowByKeyword -Keyword 'Antigravity') {
        Start-Sleep -Milliseconds 350
        $script:WShell.SendKeys('^v')
    } else {
        Show-TrayNotice -Title '已复制到剪贴板' -Message '未找到标题包含 Antigravity 的窗口。验收提示词已复制，请手动切到 Antigravity 粘贴并回车。' -Icon ([System.Windows.Forms.ToolTipIcon]::Info)
    }
}

function Invoke-OpenTaskFile {
    $handoff = Get-Handoff
    $taskFile = Get-OptionalProperty -Object $handoff -Name 'task_file'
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
        $script:NotifyIcon.Visible = $false
        $script:NotifyIcon.Dispose()
        [System.Windows.Forms.Application]::Exit()
    })
    [void]$script:ContextMenu.Items.Add($exitItem)
}

$script:ContextMenu.Add_Opening({ Rebuild-ContextMenu })
$script:NotifyIcon.ContextMenuStrip = $script:ContextMenu

# ---------------------------------------------------------------------------
# Polling Timer (2s interval for handoff.json updated_at changes)
# ---------------------------------------------------------------------------
function Test-NewHandoff {
    $handoff = Get-Handoff
    if ($null -eq $handoff) {
        return
    }
    $updatedAt = Get-OptionalProperty -Object $handoff -Name 'updated_at'
    $title = Get-OptionalProperty -Object $handoff -Name 'title'
    $ts = if (-not [string]::IsNullOrWhiteSpace($updatedAt)) { [string]$updatedAt } else { [string]$title }

    if ([string]::IsNullOrWhiteSpace($ts)) {
        return
    }

    if ($null -eq $script:LastLoadedTimestamp) {
        $script:LastLoadedTimestamp = $ts
        $script:HasUnreadTask = $true
        Update-TrayAppearance -Handoff $handoff
    } elseif ($script:LastLoadedTimestamp -ne $ts) {
        $script:LastLoadedTimestamp = $ts
        $script:HasUnreadTask = $true
        Update-TrayAppearance -Handoff $handoff
    }
}

$script:PollTimer = New-Object System.Windows.Forms.Timer
$script:PollTimer.Interval = 2000
$script:PollTimer.Add_Tick({ Test-NewHandoff })
$script:PollTimer.Start()

Test-NewHandoff
Update-TrayAppearance

# Keep WinForms message loop alive without showing a window.
[System.Windows.Forms.Application]::Run()
