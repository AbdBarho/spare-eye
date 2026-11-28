# Builds PhoneCam.apk without Gradle, using the portable toolchain in ..\_buildtools.
$ErrorActionPreference = 'Stop'
$root  = $PSScriptRoot
$tools = Join-Path $root '..\_buildtools' | Resolve-Path
$jdk   = Get-ChildItem "$tools\jdk" -Directory | Select-Object -First 1
$bt    = "$tools\sdk\android-14"
$jar   = "$tools\sdk\android-6.0\android.jar"
$out   = Join-Path $root 'build'
$env:JAVA_HOME = $jdk.FullName
$env:PATH = "$($jdk.FullName)\bin;$env:PATH"

Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$out\classes", "$out\dex" | Out-Null

$sources = Get-ChildItem "$root\src" -Recurse -Filter *.java | ForEach-Object FullName
& javac -encoding UTF-8 -nowarn -Xlint:-options -source 8 -target 8 -bootclasspath $jar -d "$out\classes" @sources
if ($LASTEXITCODE) { throw 'javac failed' }

$classes = Get-ChildItem "$out\classes" -Recurse -Filter *.class | ForEach-Object FullName
& "$bt\d8.bat" --release --min-api 23 --lib $jar --output "$out\dex" @classes
if ($LASTEXITCODE) { throw 'd8 failed' }

& "$bt\aapt.exe" package -f -M "$root\AndroidManifest.xml" -I $jar -F "$out\unsigned.apk"
if ($LASTEXITCODE) { throw 'aapt failed' }
Push-Location "$out\dex"; & "$bt\aapt.exe" add "$out\unsigned.apk" classes.dex | Out-Null; Pop-Location

& "$bt\zipalign.exe" -f 4 "$out\unsigned.apk" "$out\aligned.apk"
$ks = "$root\signing.keystore"
if (-not (Test-Path $ks)) {
    & keytool -genkeypair -keystore $ks -storepass phonecam -keypass phonecam -alias phonecam `
        -keyalg RSA -keysize 2048 -validity 36500 -dname 'CN=PhoneCam' 2>&1 | Out-Null
}
& "$bt\apksigner.bat" sign --ks $ks --ks-pass pass:phonecam --out "$root\PhoneCam.apk" "$out\aligned.apk"
if ($LASTEXITCODE) { throw 'apksigner failed' }
Write-Output "Built $root\PhoneCam.apk"
