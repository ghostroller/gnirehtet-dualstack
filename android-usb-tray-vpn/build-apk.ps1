param(
    [string] $SdkRoot = $(if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { $env:ANDROID_SDK_ROOT }),
    [string] $Platform = 'android-35',
    [string] $BuildTools = '35.0.0',
    [string] $JavaHome = $env:JAVA_HOME,
    [string] $SigningKeystore,
    [string] $SigningAlias,
    [switch] $Test
)

$ErrorActionPreference = 'Stop'

function Invoke-BuildTool([string] $Tool, [string[]] $Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Tool exited with status $LASTEXITCODE"
    }
}

function Find-JavaTool([string] $Name) {
    if ($JavaHome) {
        return (Join-Path $JavaHome "bin/$Name.exe")
    }
    return (Get-Command "$Name.exe" -ErrorAction Stop).Source
}

if (!$SdkRoot) {
    throw 'Set ANDROID_HOME or pass -SdkRoot with an Android SDK installation.'
}
$androidJar = Join-Path $SdkRoot "platforms/$Platform/android.jar"
$tools = Join-Path $SdkRoot "build-tools/$BuildTools"
$javac = Find-JavaTool 'javac'
$jar = Find-JavaTool 'jar'
$keytool = Find-JavaTool 'keytool'
foreach ($required in @($androidJar, $javac, $jar, $keytool, (Join-Path $tools 'aapt2.exe'), (Join-Path $tools 'zipalign.exe'), (Join-Path $tools 'lib/d8.jar'), (Join-Path $tools 'lib/apksigner.jar'))) {
    if (!(Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Missing build dependency $required"
    }
}
$java = Join-Path (Split-Path -Parent $javac) 'java.exe'
$output = (New-Item -ItemType Directory -Force -Path (Join-Path $PSScriptRoot 'out')).FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $output ([Guid]::NewGuid().ToString('N')))).FullName
$apk = Join-Path $output 'android-usb-tray-vpn.apk'

try {
    if ($SigningKeystore) {
        if (!$SigningAlias -or !$env:ANDROID_TRAY_KEYSTORE_PASSWORD) {
            throw 'Supply -SigningAlias and ANDROID_TRAY_KEYSTORE_PASSWORD when signing with an existing keystore.'
        }
        if (!(Test-Path -LiteralPath $SigningKeystore -PathType Leaf)) {
            throw 'The supplied signing keystore does not exist.'
        }
        $key = (Resolve-Path -LiteralPath $SigningKeystore).Path
        $keyPassword = if ($env:ANDROID_TRAY_KEY_PASSWORD) {
            'env:ANDROID_TRAY_KEY_PASSWORD'
        } else {
            'env:ANDROID_TRAY_KEYSTORE_PASSWORD'
        }
        $signing = @('--ks', $key, '--ks-key-alias', $SigningAlias,
            '--ks-pass', 'env:ANDROID_TRAY_KEYSTORE_PASSWORD', '--key-pass', $keyPassword)
    } else {
        if ($SigningAlias) { throw 'Supply -SigningKeystore when specifying -SigningAlias.' }
        $key = Join-Path $output 'debug.keystore'
        if (!(Test-Path -LiteralPath $key)) {
            Invoke-BuildTool $keytool @('-genkeypair', '-keystore', $key, '-storepass', 'android', '-keypass', 'android', '-alias', 'androiddebugkey', '-keyalg', 'RSA', '-keysize', '2048', '-validity', '10000', '-dname', 'CN=Android Debug,O=Android,C=US')
        }
        $signing = @('--ks', $key, '--ks-key-alias', 'androiddebugkey', '--ks-pass', 'pass:android')
    }


    $classes = (New-Item -ItemType Directory -Path (Join-Path $stage 'classes')).FullName
    $dex = (New-Item -ItemType Directory -Path (Join-Path $stage 'dex')).FullName
    $archive = Join-Path $stage 'classes.jar'
    $unsigned = Join-Path $stage 'unsigned.apk'
    $aligned = Join-Path $stage 'aligned.apk'
    $signed = Join-Path $stage 'signed.apk'
    $sources = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'src') -Filter '*.java' -File -Recurse | ForEach-Object FullName)
    $compileJar = Join-Path $stage 'android.jar'
    Copy-Item -LiteralPath $androidJar -Destination $compileJar
    $assets = Join-Path $stage 'assets'
    $licenses = New-Item -ItemType Directory -Path (Join-Path $assets 'licenses')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'LICENSE-gnirehtet') -Destination (Join-Path $licenses.FullName 'gnirehtet.txt')

    Invoke-BuildTool $javac (@('--release', '8', '-encoding', 'UTF-8', '-cp', $compileJar, '-d', $classes) + $sources)
    if ($Test) {
        $testClasses = (New-Item -ItemType Directory -Path (Join-Path $stage 'test-classes')).FullName
        $testSource = Join-Path $PSScriptRoot 'tests/IPPacketOutputStreamTest.java'
        Invoke-BuildTool $javac @('--release', '8', '-cp', $classes, '-d', $testClasses, $testSource)
        Invoke-BuildTool $java @('-cp', "$classes;$testClasses", 'IPPacketOutputStreamTest')
    }
    Invoke-BuildTool $jar @('--create', '--file', $archive, '-C', $classes, '.')
    Invoke-BuildTool $java @('-cp', (Join-Path $tools 'lib/d8.jar'), 'com.android.tools.r8.D8', '--lib', $androidJar, '--min-api', '21', '--output', $dex, $archive)
    Invoke-BuildTool (Join-Path $tools 'aapt2.exe') @('link', '-I', $androidJar, '--manifest', (Join-Path $PSScriptRoot 'AndroidManifest.xml'), '-A', $assets, '-o', $unsigned)
    Invoke-BuildTool $jar @('--update', '--file', $unsigned, '-C', $dex, 'classes.dex')
    Invoke-BuildTool (Join-Path $tools 'zipalign.exe') @('-f', '4', $unsigned, $aligned)
    $signer = @('-jar', (Join-Path $tools 'lib/apksigner.jar'))
    Invoke-BuildTool $java ($signer + @('sign') + $signing + @('--out', $signed, $aligned))
    Invoke-BuildTool $java ($signer + @('verify', '--print-certs', $signed))
    Copy-Item -LiteralPath $signed -Destination $apk -Force
    Write-Output $apk
} finally {
    if ($stage.StartsWith($output + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
