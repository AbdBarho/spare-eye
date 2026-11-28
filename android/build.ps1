# Builds SpareEye.apk without Gradle, using the portable toolchain in ..\_buildtools.
$ErrorActionPreference = 'Stop'
$root  = $PSScriptRoot
$tools = Join-Path $root '..\_buildtools' | Resolve-Path
$jdk   = Get-ChildItem "$tools\jdk" -Directory | Select-Object -First 1
$bt    = "$tools\sdk\android-14"
$jar   = "$tools\sdk\android-6.0\android.jar"
$out   = Join-Path $root 'build'
$env:JAVA_HOME = $jdk.FullName
$env:PATH = "$($jdk.FullName)\bin;$env:PATH"

# Runs a tool and stops the build when it fails.
function Exec([string]$tool) {
    & $tool @args
    if ($LASTEXITCODE) { throw "$(Split-Path $tool -Leaf) failed" }
}

Remove-Item $out -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$out\classes", "$out\dex" | Out-Null

# core-lambda-stubs.jar lets javac compile lambdas against the Android 6.0 API; d8 desugars them.
$sources = Get-ChildItem "$root\src" -Recurse -Filter *.java | ForEach-Object FullName
Exec javac -encoding UTF-8 -nowarn '-Xlint:-options' -source 8 -target 8 `
    -bootclasspath "$jar;$bt\core-lambda-stubs.jar" -d "$out\classes" @sources

$classes = Get-ChildItem "$out\classes" -Recurse -Filter *.class | ForEach-Object FullName
Exec "$bt\d8.bat" --release --min-api 23 --lib $jar --output "$out\dex" @classes

Exec "$bt\aapt.exe" package -f -M "$root\AndroidManifest.xml" -I $jar -F "$out\unsigned.apk"
Push-Location "$out\dex"
try { Exec "$bt\aapt.exe" add "$out\unsigned.apk" classes.dex | Out-Null } finally { Pop-Location }

Exec "$bt\zipalign.exe" -f 4 "$out\unsigned.apk" "$out\aligned.apk"
$ks = "$root\signing.keystore"
if (-not (Test-Path $ks)) {
    Exec keytool -genkeypair -keystore $ks -storepass spareeye -keypass spareeye -alias spareeye `
        -keyalg RSA -keysize 2048 -validity 36500 -dname 'CN=SpareEye'
}
Exec "$bt\apksigner.bat" sign --ks $ks --ks-pass pass:spareeye --out "$root\SpareEye.apk" "$out\aligned.apk"
Write-Output "Built $root\SpareEye.apk"
