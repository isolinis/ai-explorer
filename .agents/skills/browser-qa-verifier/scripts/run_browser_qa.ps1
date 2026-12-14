param(
    [switch]$SkipLiveWww
)

$ErrorActionPreference = "Stop"

# Ensure local 127.0.0.1 test server traffic bypasses any system/sandbox HTTP proxy
$existingNoProxy = $env:NO_PROXY
if ([string]::IsNullOrWhiteSpace($existingNoProxy)) {
    $env:NO_PROXY = "127.0.0.1,localhost"
} elseif ($existingNoProxy -notmatch "127\.0\.0\.1") {
    $env:NO_PROXY = "$existingNoProxy,127.0.0.1,localhost"
}
$env:no_proxy = $env:NO_PROXY

Write-Host "[QA] 1/5 Running workspace tests..." -ForegroundColor Cyan
cargo test --offline --workspace -q
if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

Write-Host "[QA] 2/5 Running clippy (-D warnings)..." -ForegroundColor Cyan
cargo clippy --offline --workspace --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

Write-Host "[QA] 3/5 Building ai-explorer-gui.exe..." -ForegroundColor Cyan
cargo build --offline -p ai-explorer-gui
if ($LASTEXITCODE -ne 0) { throw "cargo build -p ai-explorer-gui failed (close open ai-explorer-gui.exe if locked)" }

# ==============================================================================
# SUITE 1: Deterministic Local HTTP Server + Adversarial Security Scenarios
# ==============================================================================
$tcp = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$tcp.Start()
$port = $tcp.LocalEndpoint.Port
$tcp.Stop()
$baseUrl = "http://127.0.0.1:$port"

$serverJob = Start-Job -ArgumentList $port -ScriptBlock {
    param($p)
    Add-Type -AssemblyName System.Drawing
    $bmp = New-Object System.Drawing.Bitmap(272, 92)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.TextRenderingHint = 'AntiAliasGridFit'
    $g.Clear([System.Drawing.Color]::White)
    $font = New-Object System.Drawing.Font('Segoe UI', 36, [System.Drawing.FontStyle]::Bold)
    $letters = @(@('A', '#4285F4'), @('I', '#EA4335'), @(' ', '#FBBC05'), @('S', '#4285F4'), @('e', '#34A853'), @('a', '#EA4335'), @('r', '#4285F4'), @('c', '#34A853'), @('h', '#EA4335'))
    $x = 18
    foreach ($item in $letters) {
        $brush = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml($item[1]))
        $g.DrawString($item[0], $font, $brush, $x, 18)
        $x += 26
        $brush.Dispose()
    }
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngBytes = $ms.ToArray()
    $g.Dispose()
    $bmp.Dispose()

    $listener = New-Object System.Net.HttpListener
    $listener.Prefixes.Add("http://127.0.0.1:$p/")
    $listener.Start()
    try {
        while ($listener.IsListening) {
            $ctx = $listener.GetContext()
            $req = $ctx.Request
            $resp = $ctx.Response
            $path = $req.Url.AbsolutePath

            if ($path -eq "/logo.png") {
                $resp.ContentType = "image/png"
                $resp.ContentLength64 = $pngBytes.Length
                $resp.OutputStream.Write($pngBytes, 0, $pngBytes.Length)
            } elseif ($path -eq "/search") {
                $q = $req.QueryString["q"]
                if (-not $q) { $q = "(empty)" }
                $qEsc = [System.Net.WebUtility]::HtmlEncode($q)
                $html = @"
<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="UTF-8" />
  <title>Resultados para $qEsc</title>
  <style>
    body { background: #ffffff; color: #1f2937; margin: 0; padding: 24px; font-family: sans-serif; }
    .topbar { display: flex; align-items: center; gap: 16px; padding-bottom: 14px; border-bottom: 1px solid #e2e8f0; }
    .result { max-width: 700px; margin: 16px 0; padding: 14px; border: 1px solid #e2e8f0; border-radius: 8px; }
    h2 { color: #1d4ed8; margin: 0 0 6px 0; }
  </style>
</head>
<body>
  <div class="topbar">
    <img src="/logo.png" width="136" height="46" alt="AI Search" />
    <h1>Resultados para: $qEsc</h1>
  </div>
  <main>
    <div class="result">
      <h2><a href="http://127.0.0.1:$p/">AI Explorer — Motor semántico nativo en Rust</a></h2>
      <p>Navegación real verificada por HTTP con búsqueda GET ?q=$qEsc, Semantic DOM y seguridad por capacidades.</p>
    </div>
    <div class="result">
      <h2><a href="http://127.0.0.1:$p/">Benchmark: Modo puramente semántico READ_ONLY</a></h2>
      <p>Compara múltiples tiendas en milisegundos sin abrir pestañas ni ejecutar anuncios.</p>
    </div>
  </main>
</body>
</html>
"@
                $buf = [System.Text.Encoding]::UTF8.GetBytes($html)
                $resp.ContentType = "text/html; charset=utf-8"
                $resp.ContentLength64 = $buf.Length
                $resp.OutputStream.Write($buf, 0, $buf.Length)
            } else {
                $html = @"
<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="UTF-8" />
  <title>AI Search — QA Home</title>
  <style>
    body { background: #ffffff; color: #1f1f1f; margin: 0; padding: 12px; font-family: sans-serif; }
    .topbar { display: flex; justify-content: flex-end; align-items: center; gap: 16px; height: 44px; padding: 0 16px; }
    .login { background: #0b57d0; color: #ffffff; padding: 8px 20px; border-radius: 100px; }
    .search-input { width: 480px; height: 32px; border: 1px solid #cbd5e1; border-radius: 16px; padding: 4px 14px; }
    .btn { display: inline-block; background: #f3f5f6; border: 1px solid #cbd5e1; border-radius: 6px; padding: 6px 16px; margin: 6px; }
  </style>
</head>
<body>
  <div class="topbar">
    <a href="/search?q=mail">Correo</a>
    <a href="/search?q=imagenes">Imágenes</a>
    <a class="login" href="/search?q=login">Iniciar sesión</a>
  </div>
  <center>
    <img src="/logo.png" width="272" height="92" style="padding: 24px 0 14px" alt="AI Search" />
    <form action="/search">
      <input class="search-input" type="text" name="q" title="Buscar con AI Search" value="" />
      <br />
      <input class="btn" type="submit" value="Buscar ahora" />
      <input class="btn" type="submit" value="Voy a tener suerte" />
    </form>
  </center>
</body>
</html>
"@
                $buf = [System.Text.Encoding]::UTF8.GetBytes($html)
                $resp.ContentType = "text/html; charset=utf-8"
                $resp.ContentLength64 = $buf.Length
                $resp.OutputStream.Write($buf, 0, $buf.Length)
            }
            $resp.OutputStream.Close()
        }
    } finally {
        $listener.Stop()
    }
}

Start-Sleep -Milliseconds 400

$scriptSteps = @(
    @{ op = "wait_ms"; ms = 900 },
    @{ op = "set_view"; view = "som_off" },
    @{ op = "focus_and_type"; text = "rust browser"; input_index = 0 },
    @{ op = "wait_ms"; ms = 350 },
    @{ op = "screenshot"; path = "target/qa_1_search_typed.png" },
    @{ op = "press_enter" },
    @{ op = "wait_ms"; ms = 900 },
    @{ op = "screenshot"; path = "target/qa_2_search_results.png" },
    @{ op = "run_compare"; targets = @(
        "tests/fixtures/compare_store_1.html",
        "tests/fixtures/compare_store_2.html",
        "tests/fixtures/compare_store_3.html",
        "tests/fixtures/compare_store_4.html"
    ) },
    @{ op = "wait_ms"; ms = 500 },
    @{ op = "probe_buy_block"; target = "tests/fixtures/compare_store_4.html" },
    @{ op = "wait_ms"; ms = 400 },
    @{ op = "screenshot"; path = "target/qa_3_compare.png" },
    @{ op = "navigate"; target = "tests/fixtures/bureaucracy_form.html" },
    @{ op = "wait_ms"; ms = 500 },
    @{ op = "run_autofill" },
    @{ op = "wait_ms"; ms = 400 },
    @{ op = "screenshot"; path = "target/qa_4_vault_autofill.png" },
    @{ op = "navigate"; target = "tests/fixtures/noisy_review_attack.html" },
    @{ op = "wait_ms"; ms = 500 },
    @{ op = "set_view"; view = "reader_on" },
    @{ op = "wait_ms"; ms = 400 },
    @{ op = "screenshot"; path = "target/qa_5_clean_reader.png" },
    @{ op = "set_view"; view = "reader_off" },
    @{ op = "navigate"; target = "tests/fixtures/js_interactive_app.html" },
    @{ op = "wait_ms"; ms = 500 },
    @{ op = "click_label"; label = "Sumar unidad" },
    @{ op = "set_tab"; tab = "console" },
    @{ op = "wait_ms"; ms = 400 },
    @{ op = "screenshot"; path = "target/qa_6_js_app.png" },
    @{ op = "quit"; report_path = "target/qa_report.json" }
)

$scriptJson = $scriptSteps | ConvertTo-Json -Depth 5
[System.IO.File]::WriteAllText("target/qa_script.json", $scriptJson, [System.Text.UTF8Encoding]::new($false))

Write-Host "[QA] 4/5 Running Suite 1 (Local HTTP + Security Scenarios) against $baseUrl ..." -ForegroundColor Cyan
Remove-Item -Path "target/qa_1_search_typed.png","target/qa_2_search_results.png","target/qa_3_compare.png","target/qa_4_vault_autofill.png","target/qa_5_clean_reader.png","target/qa_6_js_app.png","target/qa_report.json" -Force -ErrorAction SilentlyContinue
try {
    $proc = Start-Process -FilePath "target\debug\ai-explorer-gui.exe" `
        -ArgumentList @("$baseUrl/", "--gui-script", "target/qa_script.json") `
        -PassThru
    $exited = $proc.WaitForExit(35000)
    if (-not $exited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        throw "ai-explorer-gui.exe timed out after 35s during Suite 1"
    }
    if ($proc.ExitCode -ne 0) {
        throw "ai-explorer-gui.exe exited with non-zero code $($proc.ExitCode) during Suite 1"
    }
} finally {
    Stop-Job -Job $serverJob -ErrorAction SilentlyContinue
    Remove-Job -Job $serverJob -Force -ErrorAction SilentlyContinue
}

if (-not (Test-Path "target/qa_report.json")) {
    throw "target/qa_report.json was not generated"
}
Write-Host "[QA] Suite 1 complete -> target/qa_report.json + target/qa_1..6.png" -ForegroundColor Green

# ==============================================================================
# SUITE 2: Live Public WWW Navigation (Google, Wikipedia, Hacker News, Rust-lang)
# ==============================================================================
if (-not $SkipLiveWww) {
    $wwwSteps = @(
        @{ op = "wait_ms"; ms = 2500 },
        @{ op = "set_view"; view = "som_off" },
        @{ op = "focus_and_type"; text = "rust programming"; input_index = 0 },
        @{ op = "wait_ms"; ms = 500 },
        @{ op = "screenshot"; path = "target/qa_www_1_google.png" },
        @{ op = "press_enter" },
        @{ op = "wait_ms"; ms = 2800 },
        @{ op = "screenshot"; path = "target/qa_www_2_google_search.png" },
        @{ op = "navigate"; target = "https://es.wikipedia.org/wiki/Rust_(lenguaje_de_programaci%C3%B3n)" },
        @{ op = "wait_ms"; ms = 3000 },
        @{ op = "screenshot"; path = "target/qa_www_3_wikipedia.png" },
        @{ op = "set_view"; view = "reader_on" },
        @{ op = "wait_ms"; ms = 600 },
        @{ op = "screenshot"; path = "target/qa_www_4_wikipedia_reader.png" },
        @{ op = "set_view"; view = "reader_off" },
        @{ op = "navigate"; target = "https://news.ycombinator.com" },
        @{ op = "wait_ms"; ms = 2500 },
        @{ op = "screenshot"; path = "target/qa_www_5_hn.png" },
        @{ op = "navigate"; target = "https://www.rust-lang.org" },
        @{ op = "wait_ms"; ms = 2500 },
        @{ op = "screenshot"; path = "target/qa_www_6_rust_lang.png" },
        @{ op = "run_compare"; targets = @(
            "https://www.rust-lang.org",
            "https://github.com/isolinis/ai-explorer",
            "https://news.ycombinator.com"
        ) },
        @{ op = "wait_ms"; ms = 3500 },
        @{ op = "quit"; report_path = "target/qa_www_report.json" }
    )

    $wwwJson = $wwwSteps | ConvertTo-Json -Depth 5
    [System.IO.File]::WriteAllText("target/qa_www_script.json", $wwwJson, [System.Text.UTF8Encoding]::new($false))

    Write-Host "[QA] 5/5 Running Suite 2 (Live Public WWW: Google, Wikipedia, HN, Rust-lang)..." -ForegroundColor Cyan
    Remove-Item -Path "target/qa_www_1_google.png","target/qa_www_2_google_search.png","target/qa_www_3_wikipedia.png","target/qa_www_4_wikipedia_reader.png","target/qa_www_5_hn.png","target/qa_www_6_rust_lang.png","target/qa_www_report.json" -Force -ErrorAction SilentlyContinue
    $procWww = Start-Process -FilePath "target\debug\ai-explorer-gui.exe" `
        -ArgumentList @("https://www.google.com", "--gui-script", "target/qa_www_script.json") `
        -PassThru
    $exitedWww = $procWww.WaitForExit(60000)
    if (-not $exitedWww) {
        Stop-Process -Id $procWww.Id -Force -ErrorAction SilentlyContinue
        throw "ai-explorer-gui.exe timed out after 60s during Suite 2 (Live WWW)"
    }
    if ($procWww.ExitCode -ne 0) {
        throw "ai-explorer-gui.exe exited with non-zero code $($procWww.ExitCode) during Suite 2 (Live WWW)"
    }
    if (-not (Test-Path "target/qa_www_report.json")) {
        throw "target/qa_www_report.json was not generated"
    }
    Write-Host "[QA] Suite 2 (Live WWW) complete -> target/qa_www_report.json + target/qa_www_1..6.png" -ForegroundColor Green
}

Write-Host "=== SUITE 1 REPORT (target/qa_report.json) ===" -ForegroundColor Yellow
Get-Content "target/qa_report.json"
if (-not $SkipLiveWww -and (Test-Path "target/qa_www_report.json")) {
    Write-Host "=== SUITE 2 LIVE WWW REPORT (target/qa_www_report.json) ===" -ForegroundColor Yellow
    Get-Content "target/qa_www_report.json"
}
