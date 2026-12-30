<#
.SYNOPSIS
Builds a test MSI into a temporary directory and validates its MSI 5.0 Single Package Authoring schema, UI dialogs,
size budget (<= 20 MB), and administrative unpack payload integrity.

.DESCRIPTION
Runs build-msi.ps1 into $OutDir (defaulting to a unique folder under $env:TEMP so dist/ releases are untouched),
inspects every Windows Installer SQL table and stream programmatically, and executes `msiexec /a` to verify all
4 payload files unpack cleanly and match their source SHA-256 hashes.

.EXAMPLE
pwsh platforms/windows/test-msi.ps1
#>
[CmdletBinding()]
param(
    [string] $Exe = 'target/release/ecclesiapdf.exe',
    [string] $OutDir = (Join-Path ([IO.Path]::GetTempPath()) "ecclesiapdf-msi-test-$PID"),
    [string] $CrtDir,
    [switch] $KeepTemp
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Resolve-Path (Join-Path $PSScriptRoot '../..')
$buildScript = Join-Path $PSScriptRoot 'build-msi.ps1'
$extractDir = Join-Path $OutDir 'admin-extract'

function ConvertTo-Plain([object[]] $arguments) {
    , [object[]] @(for ($i = 0; $i -lt $arguments.Count; $i++) {
            $value = $arguments[$i]
            if ($value -is [psobject]) { $value.psobject.BaseObject } else { $value }
        })
}
function Invoke-Com($object, [string] $member, [object[]] $arguments = @()) {
    $object.GetType().InvokeMember($member, 'InvokeMethod', $null, $object, (ConvertTo-Plain $arguments))
}
function Get-ComProperty($object, [string] $member, [object[]] $arguments = @()) {
    $object.GetType().InvokeMember($member, 'GetProperty', $null, $object, (ConvertTo-Plain $arguments))
}

$failures = New-Object System.Collections.Generic.List[string]
function Assert-True([bool] $condition, [string] $message) {
    if (-not $condition) { $failures.Add($message) }
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
try {
    $buildArgs = @{ Release = 0; Exe = $Exe; OutDir = $OutDir }
    if ($CrtDir) { $buildArgs.CrtDir = $CrtDir }

    Write-Host "Building test MSI in $OutDir ..."
    $built = & $buildScript @buildArgs
    $msiPath = ($built | Select-Object -Last 1).FullName
    if (-not $msiPath -or -not (Test-Path $msiPath)) { throw "build-msi.ps1 did not produce an MSI file" }
    $msiItem = Get-Item $msiPath
    $sizeMb = [math]::Round($msiItem.Length / 1MB, 2)
    Write-Host "Built: $($msiItem.Name) ($sizeMb MB)"

    # 1. Naming (DD3) and size budget (<= 20 MB)
    Assert-True ($msiItem.Name -match '^EcclesiaPDF-v\d{2}-\d{2}-\d{2}\.0-v\d+\.\d+\.\d+-win-x64\.msi$') "MSI name violates DD3: $($msiItem.Name)"
    Assert-True ($msiItem.Length -le (20 * 1MB)) "MSI size $sizeMb MB exceeds 20 MB budget"

    # 2. Open MSI read-only and validate every table and cross-reference
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = Invoke-Com $installer 'OpenDatabase' @($msiPath, 0) # msiOpenDatabaseModeReadOnly
    try {
        function Read-Table([string] $table, [string[]] $cols) {
            $colSql = ($cols | ForEach-Object { "``$_``" }) -join ', '
            $view = Invoke-Com $db 'OpenView' @("SELECT $colSql FROM ``$table``")
            [void] (Invoke-Com $view 'Execute')
            $rows = New-Object System.Collections.Generic.List[hashtable]
            while ($true) {
                $rec = Invoke-Com $view 'Fetch'
                if ($null -eq $rec) { break }
                $row = @{}
                for ($i = 0; $i -lt $cols.Count; $i++) {
                    $row[$cols[$i]] = Get-ComProperty $rec 'StringData' @(($i + 1))
                }
                $rows.Add($row)
            }
            [void] (Invoke-Com $view 'Close')
            return $rows
        }

        # Database string pool codepage check (_ForceCodepage = 65001 UTF-8)
        $codepageExport = Join-Path $OutDir '_ForceCodepage.idt'
        [void] (Invoke-Com $db 'Export' @('_ForceCodepage', $OutDir, '_ForceCodepage.idt'))
        $codepageText = if (Test-Path $codepageExport) { [IO.File]::ReadAllText($codepageExport) } else { '' }
        Assert-True ($codepageText -match '(?m)^65001\t_ForceCodepage\b') "MSI database string pool must use UTF-8 codepage 65001 (_ForceCodepage), got '$($codepageText.Trim())'"

        # Summary Information checks
        $summary = Get-ComProperty $db 'SummaryInformation' @(0)
        $author = [string](Get-ComProperty $summary 'Property' @(4))
        $pageCount = [int](Get-ComProperty $summary 'Property' @(14))
        $wordCount = [int](Get-ComProperty $summary 'Property' @(15))
        $template = [string](Get-ComProperty $summary 'Property' @(7))
        [void] [Runtime.InteropServices.Marshal]::ReleaseComObject($summary)
        Assert-True ($author -eq 'Ecclesia Software Labs') "Expected SummaryInformation Author 'Ecclesia Software Labs', got '$author'"
        Assert-True ($pageCount -eq 500) "Expected MSI 5.0 Page Count 500, got $pageCount"
        Assert-True ($wordCount -eq 2) "Expected Word Count Summary 2 (compressed + UAC elevation enabled for All Users), got $wordCount"
        Assert-True ($template -eq 'x64;1033') "Expected Template 'x64;1033', got '$template'"

        # Property checks (Single Package Authoring)
        $props = @{}
        foreach ($r in (Read-Table 'Property' @('Property', 'Value'))) { $props[$r.Property] = $r.Value }
        Assert-True ($props['Manufacturer'] -eq 'Ecclesia Software Labs') "Expected Manufacturer='Ecclesia Software Labs', got '$($props['Manufacturer'])'"
        Assert-True ($props['ALLUSERS'] -eq '2') "Expected ALLUSERS=2, got '$($props['ALLUSERS'])'"
        Assert-True ($props['MSIINSTALLPERUSER'] -eq '1') "Expected MSIINSTALLPERUSER=1, got '$($props['MSIINSTALLPERUSER'])'"
        Assert-True ($props['REGISTERFILETYPES'] -eq '1') "Expected REGISTERFILETYPES=1, got '$($props['REGISTERFILETYPES'])'"
        Assert-True (-not $props.ContainsKey('AUTOCHECKUPDATES')) "Expected AUTOCHECKUPDATES unset (off by default)"
        Assert-True ($props['AUTOCHECKUPDATESDWORD'] -eq '0') "Expected AUTOCHECKUPDATESDWORD=0 by default, got '$($props['AUTOCHECKUPDATESDWORD'])'"
        Assert-True ($props['UPDATESUMMARY'] -eq 'Manual check only in Settings (off by default)') "Unexpected default UPDATESUMMARY '$($props['UPDATESUMMARY'])'"
        Assert-True ($props['ARPPRODUCTICON'] -eq 'AppIcon.ico') "Expected ARPPRODUCTICON=AppIcon.ico"
        Assert-True ($props['ErrorDialog'] -eq 'ErrorDialog') "Expected ErrorDialog='ErrorDialog'"
        Assert-True ($props['DefaultUIFont'] -eq 'DlgFont8') "Expected DefaultUIFont='DlgFont8'"
        foreach ($sec in @('OLDERFOUND', 'NEWERFOUND', 'INSTALLDIR', 'ALLUSERS', 'MSIINSTALLPERUSER', 'REGISTERFILETYPES', 'AUTOCHECKUPDATES', 'AUTOCHECKUPDATESDWORD', 'UPDATESUMMARY', 'OPENDEFAULTAPPS', 'USERCUSTOMDIR', 'EXISTINGUSERDIR', 'EXISTINGMACHINEDIR')) {
            Assert-True (($props['SecureCustomProperties'] -split ';') -contains $sec) "SecureCustomProperties missing $sec"
        }

        # Directory table: every Directory_Parent chain must terminate at TARGETDIR
        $dirs = @{}
        foreach ($r in (Read-Table 'Directory' @('Directory', 'Directory_Parent', 'DefaultDir'))) {
            $dirs[$r.Directory] = $r
        }
        Assert-True ($dirs.ContainsKey('TARGETDIR') -and $dirs['TARGETDIR'].Directory_Parent -eq '') "TARGETDIR missing or has parent"
        foreach ($d in $dirs.Keys) {
            $cur = $d; $hops = 0
            while ($cur -ne 'TARGETDIR') {
                $parent = $dirs[$cur].Directory_Parent
                Assert-True ($parent -ne '' -and $dirs.ContainsKey($parent)) "Directory '$d' has broken parent '$parent'"
                if ($parent -eq '' -or -not $dirs.ContainsKey($parent)) { break }
                $cur = $parent; $hops++
                if ($hops -gt 32) { Assert-True $false "Directory cycle at '$d'"; break }
            }
        }
        Assert-True ($dirs.ContainsKey('INSTALLDIR')) "Directory INSTALLDIR missing"
        Assert-True ($dirs.ContainsKey('ProgramFiles64Folder')) "Directory ProgramFiles64Folder missing"
        Assert-True ($dirs.ContainsKey('ProgramMenuFolder')) "Directory ProgramMenuFolder missing"
        Assert-True ($dirs.ContainsKey('System64Folder')) "Directory System64Folder missing"

        # Registry table: Root must be -1 (HKCU/HKLM dynamic)
        $regs = @{}
        $regRows = Read-Table 'Registry' @('Registry', 'Root', 'Key', 'Name', 'Value', 'Component_')
        foreach ($r in $regRows) {
            $regs[$r.Registry] = $r
            Assert-True ([int]$r.Root -eq -1) "Registry '$($r.Registry)' Root must be -1 for dual-scope, got $($r.Root)"
        }
        $autoUpdateReg = $regRows | Where-Object { $_.Registry -eq 'AutoCheckUpdatesPref' } | Select-Object -First 1
        Assert-True ($null -ne $autoUpdateReg -and $autoUpdateReg.Key -eq 'Software\EcclesiaPDF\Installer' -and $autoUpdateReg.Name -eq 'AutoCheckUpdates' -and $autoUpdateReg.Value -eq '#[AUTOCHECKUPDATESDWORD]' -and $autoUpdateReg.Component_ -eq 'App') "Missing or malformed AutoCheckUpdatesPref DWORD registry row"
        # Validate Default Programs / file type associations for all 10 supported extensions
        $regAppRow = $regRows | Where-Object { $_.Key -eq 'Software\RegisteredApplications' -and $_.Name -eq 'Ecclesia PDF' } | Select-Object -First 1
        Assert-True ($null -ne $regAppRow -and $regAppRow.Value -eq 'Software\EcclesiaPDF\Capabilities') "Missing Software\RegisteredApplications entry for Ecclesia PDF"
        $progIdCmd = $regRows | Where-Object { $_.Key -eq 'Software\Classes\EcclesiaPDF.Document\shell\open\command' } | Select-Object -First 1
        Assert-True ($null -ne $progIdCmd -and $progIdCmd.Value -eq '"[INSTALLDIR]ecclesiapdf.exe" "%1"') "Missing ProgId shell\open\command entry"
        $appAumidRow = $regRows | Where-Object { $_.Key -eq 'Software\Classes\Applications\ecclesiapdf.exe' -and $_.Name -eq 'AppUserModelID' } | Select-Object -First 1
        Assert-True ($null -ne $appAumidRow -and $appAumidRow.Value -eq 'com.ecclesiapdf.app') "Missing Applications\ecclesiapdf.exe AppUserModelID"
        $progIdAumidRow = $regRows | Where-Object { $_.Key -eq 'Software\Classes\EcclesiaPDF.Document' -and $_.Name -eq 'AppUserModelID' } | Select-Object -First 1
        Assert-True ($null -ne $progIdAumidRow -and $progIdAumidRow.Value -eq 'com.ecclesiapdf.app') "Missing ProgId AppUserModelID"
        $shortcutProps = Read-Table 'MsiShortcutProperty' @('MsiShortcutProperty', 'Shortcut_', 'PropertyKey', 'PropVariantValue')
        $startMenuAumid = $shortcutProps | Where-Object { $_.Shortcut_ -eq 'StartMenu' -and $_.PropertyKey -eq 'System.AppUserModel.ID' } | Select-Object -First 1
        Assert-True ($null -ne $startMenuAumid -and $startMenuAumid.PropVariantValue -eq 'com.ecclesiapdf.app') "Missing StartMenu MsiShortcutProperty System.AppUserModel.ID = com.ecclesiapdf.app"
        $expectedExtensions = @('.pdf', '.xps', '.oxps', '.epub', '.cbz', '.cbr', '.mobi', '.prc', '.fb2', '.djvu', '.expdf', '.md', '.markdown', '.html', '.htm', '.xhtml', '.svg')
        foreach ($ext in $expectedExtensions) {
            $extTag = $ext.TrimStart('.')
            $expectedProgId = "EcclesiaPDF.$extTag"
            $capRow = $regRows | Where-Object { $_.Key -eq 'Software\EcclesiaPDF\Capabilities\FileAssociations' -and $_.Name -eq $ext } | Select-Object -First 1
            Assert-True ($null -ne $capRow -and $capRow.Value -eq $expectedProgId) "Missing Capabilities\FileAssociations entry for $ext -> $expectedProgId"
            $owRow = $regRows | Where-Object { $_.Key -eq "Software\Classes\$ext\OpenWithProgids" -and $_.Name -eq $expectedProgId } | Select-Object -First 1
            Assert-True ($null -ne $owRow) "Missing Software\Classes\$ext\OpenWithProgids entry for $expectedProgId"
            $iconRow = $regRows | Where-Object { $_.Key -eq "Software\Classes\$expectedProgId\DefaultIcon" -and $_.Name -eq '' } | Select-Object -First 1
            Assert-True ($null -ne $iconRow -and $iconRow.Value -match '^"\[INSTALLDIR\]ecclesiapdf\.exe",-\d+$') "Missing quoted Flush DefaultIcon resource for $expectedProgId"
            $progAppRow = $regRows | Where-Object { $_.Key -eq "Software\Classes\$expectedProgId\Application" -and $_.Name -eq 'ApplicationName' } | Select-Object -First 1
            Assert-True ($null -ne $progAppRow -and $progAppRow.Value -eq 'Ecclesia PDF') "Missing ProgID ApplicationName for $expectedProgId"
            $supRow = $regRows | Where-Object { $_.Key -eq 'Software\Classes\Applications\ecclesiapdf.exe\SupportedTypes' -and $_.Name -eq $ext } | Select-Object -First 1
            Assert-True ($null -ne $supRow) "Missing Applications\ecclesiapdf.exe\SupportedTypes entry for $ext"
            $ctxVerb = $regRows | Where-Object { $_.Key -eq "Software\Classes\SystemFileAssociations\$ext\shell\EcclesiaPDF.Open" -and $_.Name -eq '' } | Select-Object -First 1
            Assert-True ($null -ne $ctxVerb -and $ctxVerb.Value -eq 'Open in Ecclesia PDF') "Missing Explorer context menu verb for $ext"
            $ctxCmd = $regRows | Where-Object { $_.Key -eq "Software\Classes\SystemFileAssociations\$ext\shell\EcclesiaPDF.Open\command" -and $_.Name -eq '' } | Select-Object -First 1
            Assert-True ($null -ne $ctxCmd -and $ctxCmd.Value -eq '"[INSTALLDIR]ecclesiapdf.exe" "%1"') "Missing Explorer context menu command for $ext"
        }

        # Component table: Directory_ and KeyPath valid, FileAssoc component conditioned on REGISTERFILETYPES = "1"
        $filesTbl = @{}
        foreach ($r in (Read-Table 'File' @('File', 'Component_', 'FileName', 'FileSize'))) { $filesTbl[$r.File] = $r }
        Assert-True ($filesTbl.Count -eq 4) "Expected 4 files in File table, got $($filesTbl.Count)"
        $components = @{}
        foreach ($c in (Read-Table 'Component' @('Component', 'Directory_', 'Attributes', 'Condition', 'KeyPath'))) {
            $components[$c.Component] = $c
            Assert-True ($dirs.ContainsKey($c.Directory_)) "Component '$($c.Component)' references unknown Directory '$($c.Directory_)'"
            $attrs = [int]$c.Attributes
            if (($attrs -band 4) -ne 0) {
                Assert-True ($regs.ContainsKey($c.KeyPath)) "Component '$($c.Component)' registry KeyPath '$($c.KeyPath)' not in Registry table"
            } elseif ($c.KeyPath -ne '') {
                Assert-True ($filesTbl.ContainsKey($c.KeyPath)) "Component '$($c.Component)' file KeyPath '$($c.KeyPath)' not in File table"
            }
        }
        Assert-True ($components.ContainsKey('FileAssoc') -and $components['FileAssoc'].Condition -eq 'REGISTERFILETYPES = "1"') "Component 'FileAssoc' missing or lacks condition 'REGISTERFILETYPES = ""1""'"
        $featComps = Read-Table 'FeatureComponents' @('Feature_', 'Component_')
        $hasFileAssocFeat = $null -ne ($featComps | Where-Object { $_.Feature_ -eq 'Main' -and $_.Component_ -eq 'FileAssoc' } | Select-Object -First 1)
        Assert-True $hasFileAssocFeat "FeatureComponents missing ('Main', 'FileAssoc')"

        # Icon & Binary streams
        $icons = @{}
        foreach ($r in (Read-Table 'Icon' @('Name'))) { $icons[$r.Name] = $true }
        Assert-True ($icons.ContainsKey('AppIcon.ico')) "Icon stream AppIcon.ico missing"

        $binaries = @{}
        foreach ($r in (Read-Table 'Binary' @('Name'))) { $binaries[$r.Name] = $true }
        foreach ($b in @('AppIconBin', 'BannerSide', 'TopBanner', 'UpIco', 'NewFolderIco')) {
            Assert-True ($binaries.ContainsKey($b)) "Binary stream '$b' missing"
        }

        # Validate BMP Binary streams (BannerSide 164x312, TopBanner 493x58; 8bpp RLE8/indexed or 24bpp RGB)
        function Read-BinaryBytes([string] $binName) {
            $v = Invoke-Com $db 'OpenView' @("SELECT ``Data`` FROM ``Binary`` WHERE ``Name`` = '$binName'")
            [void] (Invoke-Com $v 'Execute')
            $rec = Invoke-Com $v 'Fetch'
            $sz = [int](Get-ComProperty $rec 'DataSize' @(1))
            $rawStr = Invoke-Com $rec 'ReadStream' @(1, $sz, 2) # msiReadStreamBytes = 2
            $bytes = [Text.Encoding]::Default.GetBytes($rawStr)
            [void] (Invoke-Com $v 'Close')
            return $bytes
        }
        $bannerChecks = @{ BannerSide = @(164, 312); TopBanner = @(493, 58) }
        foreach ($bn in $bannerChecks.Keys) {
            $bmp = Read-BinaryBytes $bn
            $expW = $bannerChecks[$bn][0]; $expH = $bannerChecks[$bn][1]
            $bmOk = ($bmp.Length -ge 54 -and $bmp[0] -eq 0x42 -and $bmp[1] -eq 0x4D)
            $bw = if ($bmOk) { [BitConverter]::ToInt32($bmp, 18) } else { 0 }
            $bh = if ($bmOk) { [BitConverter]::ToInt32($bmp, 22) } else { 0 }
            $bbpp = if ($bmOk) { [BitConverter]::ToUInt16($bmp, 28) } else { 0 }
            $bcomp = if ($bmOk) { [BitConverter]::ToInt32($bmp, 30) } else { -1 }
            $fmtOk = (($bbpp -eq 24 -and $bcomp -eq 0) -or ($bbpp -eq 8 -and ($bcomp -eq 0 -or $bcomp -eq 1)))
            Assert-True ($bmOk -and $bw -eq $expW -and $bh -eq $expH -and $fmtOk) "Binary '$bn' must be ${expW}x${expH} 8bpp/24bpp BMP (got ${bw}x${bh} ${bbpp}bpp comp=${bcomp})"
        }

        # TextStyle, CheckBox, RadioButton, UIText, ActionText, Error
        $styles = @{}
        foreach ($r in (Read-Table 'TextStyle' @('TextStyle', 'FaceName', 'Size'))) { $styles[$r.TextStyle] = $r }
        Assert-True ($styles.ContainsKey($props['DefaultUIFont'])) "DefaultUIFont '$($props['DefaultUIFont'])' missing from TextStyle"
        Assert-True ($styles.ContainsKey('NavBtnFont') -and $styles['NavBtnFont'].FaceName -eq 'Segoe UI' -and [int]$styles['NavBtnFont'].Size -eq 10) "TextStyle NavBtnFont must be Segoe UI 10 pt"
        foreach ($st in @('DetectInfoFont', 'DetectWarnFont', 'DetectNoneFont')) {
            Assert-True ($styles.ContainsKey($st)) "TextStyle '$st' missing"
        }

        # AppSearch + 64-bit RegLocator existing-install detection
        $appSearches = @{}
        foreach ($r in (Read-Table 'AppSearch' @('Property', 'Signature_'))) { $appSearches[$r.Property] = $r.Signature_ }
        Assert-True ($appSearches['EXISTINGUSERDIR'] -eq 'RegUserInstallDir') "AppSearch missing EXISTINGUSERDIR -> RegUserInstallDir"
        Assert-True ($appSearches['EXISTINGMACHINEDIR'] -eq 'RegMachineInstallDir') "AppSearch missing EXISTINGMACHINEDIR -> RegMachineInstallDir"
        Assert-True ($appSearches['PDFUSERCHOICE'] -eq 'PdfUserChoiceSig') "AppSearch missing PDFUSERCHOICE -> PdfUserChoiceSig"
        Assert-True ($appSearches['PDFUSERCHOICELATEST'] -eq 'PdfUserChoiceLatestSig') "AppSearch missing PDFUSERCHOICELATEST -> PdfUserChoiceLatestSig"

        $regLocators = @{}
        foreach ($r in (Read-Table 'RegLocator' @('Signature_', 'Root', 'Key', 'Name', 'Type'))) { $regLocators[$r.Signature_] = $r }
        Assert-True ($regLocators.ContainsKey('RegUserInstallDir') -and [int]$regLocators['RegUserInstallDir'].Root -eq 1 -and $regLocators['RegUserInstallDir'].Key -eq 'Software\EcclesiaPDF\Installer' -and $regLocators['RegUserInstallDir'].Name -eq 'InstallDir' -and [int]$regLocators['RegUserInstallDir'].Type -eq 18) "RegUserInstallDir must read 64-bit HKCU raw InstallDir (Type=18)"
        Assert-True ($regLocators.ContainsKey('RegMachineInstallDir') -and [int]$regLocators['RegMachineInstallDir'].Root -eq 2 -and $regLocators['RegMachineInstallDir'].Key -eq 'Software\EcclesiaPDF\Installer' -and $regLocators['RegMachineInstallDir'].Name -eq 'InstallDir' -and [int]$regLocators['RegMachineInstallDir'].Type -eq 18) "RegMachineInstallDir must read 64-bit HKLM raw InstallDir (Type=18)"

        $radios = Read-Table 'RadioButton' @('Property', 'Order', 'Value', 'Text')
        $scopeRadios = @($radios | Where-Object { $_.Property -eq 'INSTALLSCOPE' })
        Assert-True ($scopeRadios.Count -eq 2) "Expected 2 INSTALLSCOPE radio buttons, got $($scopeRadios.Count)"
        Assert-True (($scopeRadios.Value -contains 'PerUser') -and ($scopeRadios.Value -contains 'PerMachine')) "INSTALLSCOPE radio buttons must include PerUser and PerMachine"

        $checkboxes = @{}
        foreach ($r in (Read-Table 'CheckBox' @('Property', 'Value'))) { $checkboxes[$r.Property] = $r.Value }
        Assert-True ($checkboxes['LAUNCHAPP'] -eq '1') "CheckBox LAUNCHAPP missing or != 1"
        Assert-True ($checkboxes['REGISTERFILETYPES'] -eq '1') "CheckBox REGISTERFILETYPES missing or != 1"
        Assert-True ($checkboxes['AUTOCHECKUPDATES'] -eq '1') "CheckBox AUTOCHECKUPDATES missing or != 1"
        Assert-True ($checkboxes['OPENDEFAULTAPPS'] -eq '1') "CheckBox OPENDEFAULTAPPS missing or != 1"

        $uiTextMap = @{}
        foreach ($r in (Read-Table 'UIText' @('Key', 'Text'))) { $uiTextMap[$r.Key] = $r.Text }
        Assert-True ($uiTextMap.ContainsKey('NewFolder')) "UIText missing NewFolder (required by DirectoryListNew)"

        # Dialog & Control cross-reference integrity
        $dialogs = @{}
        foreach ($r in (Read-Table 'Dialog' @('Dialog', 'Attributes', 'Control_First', 'Control_Default', 'Control_Cancel'))) {
            $dialogs[$r.Dialog] = $r
        }
        $requiredDialogs = @(
            'PrepareDialog', 'WelcomeDialog', 'ScopeDialog', 'FolderDialog', 'BrowseDialog',
            'VerifyReadyDialog', 'MaintenanceDialog', 'ProgressDialog', 'ExitDialog',
            'CancelDialog', 'UserExitDialog', 'FatalErrorDialog', 'ErrorDialog'
        )
        foreach ($d in $requiredDialogs) {
            Assert-True ($dialogs.ContainsKey($d)) "Required dialog '$d' missing from Dialog table"
        }
        Assert-True (([int]$dialogs['ErrorDialog'].Attributes -band 65536) -ne 0) "ErrorDialog missing Error attribute (65536)"
        Assert-True (([int]$dialogs['ProgressDialog'].Attributes -band 2) -eq 0) "ProgressDialog must be modeless (Modal bit clear)"
        Assert-True (([int]$dialogs['PrepareDialog'].Attributes -band 2) -eq 0) "PrepareDialog must be modeless (Modal bit clear)"

        $controlsByDialog = @{}
        foreach ($d in $dialogs.Keys) { $controlsByDialog[$d] = @{} }
        $hasElevationShield = $false
        $hasPathEdit = $false
        $hasDirCombo = $false
        $hasDirList = $false
        $hasProgressBar = $false
        foreach ($c in (Read-Table 'Control' @('Dialog_', 'Control', 'Type', 'Width', 'Attributes', 'Property', 'Text', 'Control_Next'))) {
            Assert-True ($dialogs.ContainsKey($c.Dialog_)) "Control '$($c.Dialog_).$($c.Control)' references missing Dialog"
            if ($dialogs.ContainsKey($c.Dialog_)) { $controlsByDialog[$c.Dialog_][$c.Control] = $c }
            $attrs = [int]$c.Attributes
            if ($c.Dialog_ -eq 'VerifyReadyDialog' -and $c.Type -eq 'PushButton' -and (($attrs -band 8388608) -ne 0)) {
                $hasElevationShield = $true
            }
            if ($c.Dialog_ -eq 'FolderDialog' -and $c.Type -eq 'PathEdit' -and $c.Property -eq 'INSTALLDIR') { $hasPathEdit = $true }
            if ($c.Dialog_ -eq 'BrowseDialog' -and $c.Type -eq 'DirectoryCombo') { $hasDirCombo = $true }
            if ($c.Dialog_ -eq 'BrowseDialog' -and $c.Type -eq 'DirectoryList') { $hasDirList = $true }
            if ($c.Dialog_ -eq 'ProgressDialog' -and $c.Type -eq 'ProgressBar') { $hasProgressBar = $true }
            if ($c.Type -eq 'PushButton' -and $c.Control -eq 'Back') {
                Assert-True ($c.Text -eq ('{\NavBtnFont}' + ([char]0x276E) + '  &Back')) "PushButton '$($c.Dialog_).Back' should use 10pt wide left chevron label, got '$($c.Text)'"
                Assert-True ([int]$c.Width -eq 46) "PushButton '$($c.Dialog_).Back' should have width 46, got $($c.Width)"
            } elseif ($c.Type -eq 'PushButton' -and $c.Control -eq 'Next') {
                Assert-True ($c.Text -eq ('{\NavBtnFont}&Next  ' + ([char]0x276F))) "PushButton '$($c.Dialog_).Next' should use 10pt wide right chevron label, got '$($c.Text)'"
                Assert-True ([int]$c.Width -eq 46) "PushButton '$($c.Dialog_).Next' should have width 46, got $($c.Width)"
            }
            if ($c.Type -in @('Bitmap', 'Icon') -or ($c.Type -eq 'PushButton' -and (($attrs -band 524288) -ne 0))) {
                Assert-True ($binaries.ContainsKey($c.Text)) "Control '$($c.Dialog_).$($c.Control)' references missing Binary '$($c.Text)'"
            }
        }
        Assert-True $hasElevationShield "VerifyReadyDialog missing PushButton with ElevationShield (8388608)"
        Assert-True $hasPathEdit "FolderDialog missing PathEdit bound to INSTALLDIR"
        Assert-True ($controlsByDialog['ScopeDialog'].ContainsKey('ExistingGroup') -and $controlsByDialog['ScopeDialog']['ExistingGroup'].Type -eq 'GroupBox') "ScopeDialog missing ExistingGroup GroupBox"
        foreach ($sc in @('ExistingStatusUser', 'ExistingStatusMachine', 'ExistingStatusBoth', 'ExistingStatusNone', 'ExistingPathUserOnly', 'ExistingPathMachineOnly', 'ExistingPathBothUser', 'ExistingPathBothMachine', 'ExistingPathNone')) {
            Assert-True ($controlsByDialog['ScopeDialog'].ContainsKey($sc)) "ScopeDialog missing detection control '$sc'"
        }
        Assert-True ($controlsByDialog['FolderDialog'].ContainsKey('FileAssocCheckBox') -and $controlsByDialog['FolderDialog']['FileAssocCheckBox'].Property -eq 'REGISTERFILETYPES') "FolderDialog missing FileAssocCheckBox bound to REGISTERFILETYPES"
        Assert-True ($controlsByDialog['FolderDialog'].ContainsKey('UpdateNotifyCheckBox') -and $controlsByDialog['FolderDialog']['UpdateNotifyCheckBox'].Type -eq 'CheckBox' -and $controlsByDialog['FolderDialog']['UpdateNotifyCheckBox'].Property -eq 'AUTOCHECKUPDATES') "FolderDialog missing UpdateNotifyCheckBox bound to AUTOCHECKUPDATES"
        Assert-True ($controlsByDialog['VerifyReadyDialog'].ContainsKey('UpdateValue') -and $controlsByDialog['VerifyReadyDialog']['UpdateValue'].Text -eq '[UPDATESUMMARY]') "VerifyReadyDialog missing UpdateValue bound to [UPDATESUMMARY]"
        Assert-True ($controlsByDialog['ExitDialog'].ContainsKey('DefaultAppsCheckBox') -and $controlsByDialog['ExitDialog']['DefaultAppsCheckBox'].Property -eq 'OPENDEFAULTAPPS') "ExitDialog missing DefaultAppsCheckBox bound to OPENDEFAULTAPPS"
        Assert-True ($hasDirCombo -and $hasDirList) "BrowseDialog missing DirectoryCombo / DirectoryList"
        Assert-True $hasProgressBar "ProgressDialog missing ProgressBar"

        # Verify Dialog.Control_First, Control_Default, Control_Cancel, and Control.Control_Next
        foreach ($d in $dialogs.Keys) {
            $dlg = $dialogs[$d]
            $ctls = $controlsByDialog[$d]
            Assert-True ($ctls.ContainsKey($dlg.Control_First)) "Dialog '$d' Control_First '$($dlg.Control_First)' does not exist"
            if ($dlg.Control_Default -ne '') {
                Assert-True ($ctls.ContainsKey($dlg.Control_Default)) "Dialog '$d' Control_Default '$($dlg.Control_Default)' does not exist"
            }
            if ($dlg.Control_Cancel -ne '') {
                Assert-True ($ctls.ContainsKey($dlg.Control_Cancel)) "Dialog '$d' Control_Cancel '$($dlg.Control_Cancel)' does not exist"
            }
            foreach ($cn in $ctls.Keys) {
                $nxt = $ctls[$cn].Control_Next
                if ($d -eq 'ErrorDialog' -and $cn -in @('O', 'C', 'Y', 'N', 'R', 'I', 'A')) {
                    Assert-True ($nxt -eq '') "ErrorDialog button '$cn' Control_Next must be empty to prevent MSI Error 2814 (got '$nxt')"
                } elseif ($nxt -ne '') {
                    Assert-True ($ctls.ContainsKey($nxt)) "Control '$d.$cn' Control_Next '$nxt' does not exist"
                }
            }
        }

        # Verify ControlEvent targets (dialogs, custom actions, standard browse events)
        $customActions = @{}
        foreach ($r in (Read-Table 'CustomAction' @('Action', 'Type'))) { $customActions[$r.Action] = [int]$r.Type }
        Assert-True ($customActions.ContainsKey('RefreshShell') -and $customActions['RefreshShell'] -eq 98) "CustomAction RefreshShell missing or not Type 98"
        Assert-True ($customActions.ContainsKey('OpenDefaultApps') -and $customActions['OpenDefaultApps'] -eq 226) "CustomAction OpenDefaultApps missing or not Type 226 (async, ignore exit)"
        Assert-True ($customActions.ContainsKey('UncheckDefaultApps') -and $customActions['UncheckDefaultApps'] -eq 51) "CustomAction UncheckDefaultApps missing or not Type 51"
        Assert-True ($customActions.ContainsKey('StopRunningApp') -and $customActions['StopRunningApp'] -eq 98) "CustomAction StopRunningApp missing or not Type 98 (sync, ignore exit)"
        foreach ($ca in @('AdoptExistingUserDir', 'AdoptExistingMachineDir', 'DetectScopeMachine', 'AdoptExistingMachineScope', 'SetUpdateSummaryOn', 'SetUpdateSummaryOff', 'SetAutoCheckUpdatesOn', 'SetAutoCheckUpdatesOff')) {
            Assert-True ($customActions.ContainsKey($ca) -and $customActions[$ca] -eq 51) "CustomAction $ca missing or not Type 51"
        }
        Assert-True ($customActions.ContainsKey('SetInstallDirUser') -and $customActions['SetInstallDirUser'] -eq 35) "CustomAction SetInstallDirUser missing or not Type 35"
        $execSeq = @{}
        foreach ($r in (Read-Table 'InstallExecuteSequence' @('Action', 'Sequence'))) { $execSeq[$r.Action] = [int]$r.Sequence }
        Assert-True ($execSeq.ContainsKey('AppSearch') -and $execSeq['AppSearch'] -eq 40) "InstallExecuteSequence missing AppSearch at sequence 40"
        Assert-True ($execSeq.ContainsKey('AdoptExistingMachineScope') -and $execSeq['AdoptExistingMachineScope'] -lt $execSeq['CostInitialize']) "AdoptExistingMachineScope must run in InstallExecuteSequence before CostInitialize"
        foreach ($act in @('AdoptExistingUserDir', 'AdoptExistingMachineDir', 'DetectScopeMachine', 'SetUpdateSummaryOn', 'SetUpdateSummaryOff', 'SetAutoCheckUpdatesOn', 'SetAutoCheckUpdatesOff', 'SetInstallDirUser', 'SetInstallDirMachine')) {
            Assert-True ($execSeq.ContainsKey($act)) "InstallExecuteSequence missing '$act'"
        }
        Assert-True ($execSeq.ContainsKey('StopRunningApp') -and $execSeq.ContainsKey('InstallValidate') -and $execSeq['StopRunningApp'] -lt $execSeq['InstallValidate']) "StopRunningApp must run in InstallExecuteSequence before InstallValidate"
        Assert-True ($execSeq.ContainsKey('RefreshShell') -and $execSeq.ContainsKey('InstallFinalize') -and $execSeq['RefreshShell'] -gt $execSeq['InstallFinalize']) "RefreshShell must run in InstallExecuteSequence after InstallFinalize"
        $adminSeq = @{}
        foreach ($r in (Read-Table 'AdminExecuteSequence' @('Action', 'Sequence'))) { $adminSeq[$r.Action] = [int]$r.Sequence }
        Assert-True (-not $adminSeq.ContainsKey('StopRunningApp')) "AdminExecuteSequence must not run StopRunningApp"
        $browseEvents = @{}
        foreach ($ev in (Read-Table 'ControlEvent' @('Dialog_', 'Control_', 'Event', 'Argument', 'Condition'))) {
            Assert-True ($dialogs.ContainsKey($ev.Dialog_) -and $controlsByDialog[$ev.Dialog_].ContainsKey($ev.Control_)) "ControlEvent references missing control '$($ev.Dialog_).$($ev.Control_)'"
            if ($ev.Dialog_ -eq 'ScopeDialog' -and $ev.Event -eq '[ALLUSERS]') {
                Assert-True ($ev.Argument -eq '2') "ScopeDialog must keep ALLUSERS=2 (got '$($ev.Argument)' for '$($ev.Condition)')"
            }
            if ($ev.Event -in @('NewDialog', 'SpawnDialog')) {
                Assert-True ($dialogs.ContainsKey($ev.Argument)) "ControlEvent $($ev.Event) on '$($ev.Dialog_).$($ev.Control_)' references missing Dialog '$($ev.Argument)'"
            }
            if ($ev.Event -eq 'DoAction') {
                Assert-True ($customActions.ContainsKey($ev.Argument)) "ControlEvent DoAction on '$($ev.Dialog_).$($ev.Control_)' references missing CustomAction '$($ev.Argument)'"
            }
            if ($ev.Dialog_ -eq 'BrowseDialog') { $browseEvents[$ev.Event] = $true }
        }
        foreach ($reqEv in @('DirectoryListUp', 'DirectoryListNew', 'SetTargetPath')) {
            Assert-True ($browseEvents.ContainsKey($reqEv)) "BrowseDialog missing standard ControlEvent '$reqEv'"
        }

        # Verify ControlCondition and EventMapping targets
        foreach ($cc in (Read-Table 'ControlCondition' @('Dialog_', 'Control_', 'Action'))) {
            Assert-True ($dialogs.ContainsKey($cc.Dialog_) -and $controlsByDialog[$cc.Dialog_].ContainsKey($cc.Control_)) "ControlCondition references missing control '$($cc.Dialog_).$($cc.Control_)'"
        }
        $mappings = @{}
        foreach ($em in (Read-Table 'EventMapping' @('Dialog_', 'Control_', 'Event', 'Attribute'))) {
            Assert-True ($dialogs.ContainsKey($em.Dialog_) -and $controlsByDialog[$em.Dialog_].ContainsKey($em.Control_)) "EventMapping references missing control '$($em.Dialog_).$($em.Control_)'"
            $mappings["$($em.Dialog_):$($em.Event)"] = $em.Attribute
        }
        Assert-True ($mappings['ProgressDialog:ActionText'] -eq 'Text') "ProgressDialog missing ActionText EventMapping"
        Assert-True ($mappings['ProgressDialog:SetProgress'] -eq 'Progress') "ProgressDialog missing SetProgress EventMapping"

        # Verify InstallUISequence dialog and custom action references
        $standardActions = @(
            'FindRelatedProducts', 'AppSearch', 'LaunchConditions', 'ValidateProductID', 'CostInitialize',
            'FileCost', 'CostFinalize', 'ExecuteAction'
        )
        $uiSeq = @{}
        foreach ($r in (Read-Table 'InstallUISequence' @('Action', 'Condition', 'Sequence'))) {
            $uiSeq[$r.Action] = [int]$r.Sequence
            $known = ($standardActions -contains $r.Action) -or $dialogs.ContainsKey($r.Action) -or $customActions.ContainsKey($r.Action)
            Assert-True $known "InstallUISequence references unknown action/dialog '$($r.Action)'"
        }
        Assert-True ($uiSeq['ExitDialog'] -eq -1) "InstallUISequence ExitDialog must have Sequence -1"
        Assert-True ($uiSeq['UserExitDialog'] -eq -2) "InstallUISequence UserExitDialog must have Sequence -2"
        Assert-True ($uiSeq['FatalErrorDialog'] -eq -3) "InstallUISequence FatalErrorDialog must have Sequence -3"
        Assert-True ($uiSeq.ContainsKey('AppSearch') -and $uiSeq['AppSearch'] -eq 40) "InstallUISequence missing AppSearch at sequence 40"
        foreach ($act in @('AdoptExistingUserDir', 'AdoptExistingMachineDir', 'DetectScopeMachine', 'SetUpdateSummaryOn', 'SetUpdateSummaryOff', 'SetAutoCheckUpdatesOn', 'SetAutoCheckUpdatesOff', 'SetInstallDirUser', 'SetInstallDirMachine')) {
            Assert-True ($uiSeq.ContainsKey($act)) "InstallUISequence missing '$act'"
        }
        Assert-True ($uiSeq.ContainsKey('WelcomeDialog') -and $uiSeq.ContainsKey('MaintenanceDialog') -and $uiSeq.ContainsKey('ProgressDialog')) "InstallUISequence missing WelcomeDialog / MaintenanceDialog / ProgressDialog"

        Write-Host "MSI table & schema validation complete ($($dialogs.Count) dialogs, $($filesTbl.Count) files, $($binaries.Count) binaries)."
    }
    finally {
        [void] [Runtime.InteropServices.Marshal]::ReleaseComObject($db)
        [void] [Runtime.InteropServices.Marshal]::ReleaseComObject($installer)
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
    }

    # 2b. Live read-only MSI session test: prove AppSearch + FindRelatedProducts + CostInitialize run with zero 2228/schema errors.
    $sessionInstaller = New-Object -ComObject WindowsInstaller.Installer
    $session = Invoke-Com $sessionInstaller 'OpenPackage' @($msiPath, 1) # msiOpenPackageFlagsIgnoreMachineState = 1
    try {
        foreach ($act in @('FindRelatedProducts', 'AppSearch', 'CostInitialize', 'FileCost', 'CostFinalize')) {
            $rc = [int](Invoke-Com $session 'DoAction' @($act))
            Assert-True ($rc -eq 1) "Live MSI DoAction('$act') returned $rc (expected 1 = msiDoActionStatusSuccess)"
        }
        $pdfChoice = [string](Get-ComProperty $session 'Property' @('PDFUSERCHOICE'))
        $pdfChoiceLatest = [string](Get-ComProperty $session 'Property' @('PDFUSERCHOICELATEST'))
        $existingUserDir = [string](Get-ComProperty $session 'Property' @('EXISTINGUSERDIR'))
        $existingMachineDir = [string](Get-ComProperty $session 'Property' @('EXISTINGMACHINEDIR'))
        Write-Host "Live AppSearch verified (PDFUSERCHOICE='$pdfChoice', PDFUSERCHOICELATEST='$pdfChoiceLatest', EXISTINGUSERDIR='$existingUserDir', EXISTINGMACHINEDIR='$existingMachineDir')."
    }
    finally {
        [void] [Runtime.InteropServices.Marshal]::ReleaseComObject($session)
        [void] [Runtime.InteropServices.Marshal]::ReleaseComObject($sessionInstaller)
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
    }

    # 3. Administrative unpack test (msiexec /a) + SHA-256 verification of all 4 payload files
    New-Item -ItemType Directory -Force $extractDir | Out-Null
    $logPath = Join-Path $OutDir 'admin-extract.log'
    Write-Host "Running msiexec /a unpack test into $extractDir ..."
    $proc = Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/a', "`"$msiPath`"", '/qn', "TARGETDIR=`"$extractDir`"", '/l*v', "`"$logPath`"") -Wait -PassThru
    Assert-True ($proc.ExitCode -eq 0) "msiexec /a exited with code $($proc.ExitCode) (see $logPath)"

    $exeFull = if ([IO.Path]::IsPathRooted($Exe)) { (Resolve-Path $Exe).Path } else { (Resolve-Path (Join-Path $root $Exe)).Path }
    if (-not $CrtDir) {
        $CrtDir = Get-ChildItem -Directory -ErrorAction SilentlyContinue -Path @(
            "${env:ProgramFiles}\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT",
            "${env:ProgramFiles(x86)}\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT"
        ) | Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
    }
    $expectedSources = @{
        'ecclesiapdf.exe' = $exeFull
        'msvcp140.dll'     = (Join-Path $CrtDir 'msvcp140.dll')
        'vcruntime140.dll' = (Join-Path $CrtDir 'vcruntime140.dll')
        'vcruntime140_1.dll' = (Join-Path $CrtDir 'vcruntime140_1.dll')
    }
    $extractedFiles = Get-ChildItem -Path $extractDir -Recurse -File
    foreach ($name in $expectedSources.Keys) {
        $match = $extractedFiles | Where-Object { $_.Name -ieq $name } | Select-Object -First 1
        Assert-True ($null -ne $match) "Unpacked payload missing '$name'"
        if ($null -ne $match) {
            $srcHash = (Get-FileHash -Path $expectedSources[$name] -Algorithm SHA256).Hash
            $dstHash = (Get-FileHash -Path $match.FullName -Algorithm SHA256).Hash
            Assert-True ($srcHash -eq $dstHash) "SHA-256 mismatch for '$name' (expected $srcHash, got $dstHash)"
        }
    }

    if ($failures.Count -gt 0) {
        Write-Host "`nFAILED ($($failures.Count) issues):" -ForegroundColor Red
        foreach ($f in $failures) { Write-Host "  - $f" -ForegroundColor Red }
        exit 1
    }

    Write-Host "`nALL CHECKS PASSED: $($msiItem.Name) ($sizeMb MB <= 20 MB), all 13 dialogs & dual-scope tables valid, msiexec /a exit 0 with all 4 payload files byte-identical." -ForegroundColor Green
}
finally {
    if (-not $KeepTemp) {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $OutDir
    }
}
