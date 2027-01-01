//! Opt-in Windows WebView2 load fixture. Run the render test with GLITTY_BENCH=1.
use std::time::Instant;
pub fn enabled() -> bool {
    std::env::var_os("GLITTY_BENCH").is_some()
}
#[cfg(windows)]
pub const STATIC: &str = r#"
1..8 | ForEach-Object { [Console]::WriteLine("静态窗格 $_  abc 中文测试 中文测试") }
[Console]::ReadLine() | Out-Null
"#;
pub const STREAM: &str = r#"
Start-Sleep -Milliseconds 1200
$sw=[Diagnostics.Stopwatch]::StartNew()
for ($i=0; $i -lt 240; $i++) {
  while ($sw.Elapsed.TotalMilliseconds -lt ($i*1000/60)) { [Threading.Thread]::Sleep(1) }
  [Console]::WriteLine(("frame-{0:D3} 中文输出 abc def ghi xyz" -f $i))
}
[Console]::WriteLine("GLITTY_DONE")
[Console]::ReadLine() | Out-Null
"#;
#[derive(Default)]
pub struct Metrics {
    start: Option<Instant>,
    samples: Vec<u128>,
    bytes: usize,
    pub compare: Comparison,
}
impl Metrics {
    pub fn sent(&mut self, start: Instant, len: usize) {
        self.start = Some(start);
        self.bytes += len;
    }
    pub fn ack(&mut self) -> Option<Instant> {
        let start = self.start.take()?;
        self.samples.push(start.elapsed().as_micros());
        Some(start)
    }
    pub fn report(&mut self, progress: &str) {
        self.samples.sort_unstable();
        let n = self.samples.len();
        if n == 0 {
            return;
        }
        let mem = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id()),
            ])
            .output()
            .unwrap();
        println!(
            "GLITTY_BENCH batches={n} p50_us={} p95_us={} over_16ms={} script_bytes={} peak_ws_bytes={} {progress}",
            self.samples[n / 2],
            self.samples[95 * n / 100],
            self.samples.iter().filter(|&&n| n > 16667).count(),
            self.bytes,
            String::from_utf8_lossy(&mem.stdout).trim()
        );
    }
}

pub fn preview() -> bool {
    cfg!(windows) && std::env::var_os("GLITTY_UI_SNAPSHOT").is_some()
}

#[cfg(windows)]
pub const SAMPLE: &str = r#"
$e=[char]27
Write-Host "PowerShell"
Write-Host ""
Write-Host "PS $pwd> $e[93mcargo$e[0m build --release"
Write-Host "   $e[92mCompiling$e[0m glitty-core v0.1.0 ($pwd\crates\core)"
Write-Host "   $e[92mCompiling$e[0m glitty v0.1.0 ($pwd\crates\glitty)"
Write-Host "    $e[92mFinished$e[0m release profile [optimized]"
Write-Host ""
Write-Host -NoNewline "PS $pwd> "
[Console]::ReadLine() | Out-Null
"#;

// Opt-in snapshot of the isolated test WebView only.
#[cfg(windows)]
pub fn capture(web: &wry::WebView) -> crate::Result {
    use webview2_com::{
        CapturePreviewCompletedHandler,
        Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
    };
    use windows::{
        Win32::{
            System::Com::{STGM_CREATE, STGM_SHARE_EXCLUSIVE, STGM_WRITE},
            UI::Shell::SHCreateStreamOnFileW,
        },
        core::HSTRING,
    };
    use wry::WebViewExtWindows;
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/glitty-preview.png");
    let (tx, rx) = std::sync::mpsc::channel();
    // SAFETY: all interfaces live on this WebView's owning thread until the callback completes.
    unsafe {
        let stream = SHCreateStreamOnFileW(
            &HSTRING::from(path.as_os_str()),
            (STGM_CREATE | STGM_WRITE | STGM_SHARE_EXCLUSIVE).0,
        )?;
        web.webview().CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &CapturePreviewCompletedHandler::create(Box::new(move |status| {
                let _ = tx.send(status);
                Ok(())
            })),
        )?;
        webview2_com::wait_with_pump(rx)??;
    }
    Ok(())
}

// A fresh host process per trial, driven by tools/compare.py. No user profile
// or layout is consulted. Timestamps are UTC microseconds from the same OS.
pub fn comparing() -> bool {
    std::env::var_os("GLITTY_COMPARE").is_some()
}
#[cfg(windows)]
pub const COMPARE: &str = r#"
[Console]::WriteLine("GLITTY_READY")
Start-Sleep -Milliseconds 1500
if ($env:GLITTY_HAN) {
    [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
    # 24 changing Han characters plus eight repeated ones per write.
    $han = -join [char[]](0x4e00..0x6dff)
    $han += $han.Substring(0,24)
}
$prefixes=@('ku','kub','kube','kubec','kubect','kubec','kube','kub')
foreach($rate in 60,120,121) {
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $typing=($rate -eq 121 -and $env:GLITTY_HINTS)
    $count=if ($typing) {60} else {240}
    $hz=if ($typing) {20} else {[Math]::Min([int]$rate,120)}
    for($n=0;$n -lt $count;$n++) {
        $deadline=1000.0*$n/$hz
        # Sleep(1) can round up to 16 ms on Windows, grouping 120 Hz writes in pairs.
        while ($watch.Elapsed.TotalMilliseconds -lt $deadline) { [Threading.Thread]::SpinWait(1000) }
        if ($env:GLITTY_HAN) { $payload = "中文终端性能测试"+$han.Substring(($n*24)%8192,24) }
        $us=[long](([DateTime]::UtcNow.Ticks-621355968000000000L) / 10)
        $line="mark-$rate-$n-$us- abcdef 0123456789 中文输出 abcdef"
        if ($env:GLITTY_HAN) { $line="mark-$rate-$n-$us- $payload" }
        if($typing) {
            $prompt='$ '+$prefixes[$n%8]
            [Console]::Write(([char]13).ToString()+$line+[Environment]::NewLine+$prompt)
        } elseif($rate -eq 121) {
            [Console]::Write(([char]13).ToString()+$line.PadRight(70))
        } else {
            [Console]::WriteLine($line)
        }
    }
    Start-Sleep -Milliseconds 350
}
[Console]::WriteLine()
[Console]::WriteLine("GLITTY_FINISHED")
[Console]::ReadLine() | Out-Null
"#;
#[derive(Default)]
pub struct Comparison {
    ready: u128,
    minimize: u128,
    restore: u128,
    resumed: u128,
    rows: Vec<(u32, u32, u128, u128, u128)>,
    han_seen: bool,
    hint_frames: usize,
}
impl Comparison {
    pub fn tick(&mut self, window: &tao::window::Window) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        if self.ready == 0 {
            return false;
        }
        if self.minimize == 0 && now > self.ready + 1_500_000 {
            self.minimize = now;
            window.set_minimized(true);
        } else if self.minimize != 0 && self.restore == 0 && now > self.minimize + 4_500_000 {
            assert!(window.is_minimized());
            self.restore = now;
            window.set_minimized(false);
            return true;
        }
        self.resumed > 0 && now > self.resumed + 1_200_000
    }
    pub fn observe(&mut self, ui: &crate::ui::Ui, start: Instant, adapter: &str) -> bool {
        let draw = start.elapsed().as_micros();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        ui.panes.with(|panes| {
            let Some(pane) = panes.first() else {
                return false;
            };
            let contains = |marker: &str| pane.runs.iter().any(|r| r.text.contains(marker));
            if self.ready == 0 && contains("GLITTY_READY") {
                self.ready = now;
            }
            if self.restore > 0 && contains("GLITTY_WHILE_HIDDEN") {
                if self.resumed == 0 {
                    self.resumed = now;
                }
                if now > self.resumed + 1_200_000 {
                    let data = serde_json::json!({
                        "ready_us": self.ready,
                        "adapter": adapter,
                        "grid": ui.size.get(),
                        "minimize": self.minimize,
                        "restore": self.restore,
                        "resumed": self.resumed
                    });
                    println!("GLITTY_RESULT {data}");
                    return true;
                }
            }
            // Earlier lines may still be visible in the same viewport. Count
            // only the newest marker, once, regardless of cursor redraws.
            let newest = pane
                .runs
                .iter()
                .rev()
                .find_map(|r| r.text.strip_prefix("mark-"));
            if let Some((rate, n, sent)) = newest.and_then(marker)
                && self
                    .rows
                    .last()
                    .is_none_or(|row| (row.0, row.1) < (rate, n))
            {
                if !self.han_seen && std::env::var_os("GLITTY_HAN").is_some() {
                    self.han_seen = pane
                        .runs
                        .iter()
                        .flat_map(|r| r.text.chars())
                        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
                        .take(24)
                        .count()
                        == 24;
                }
                self.hint_frames += usize::from(rate == 121 && pane.suggestion.is_some());
                self.rows.push((rate, n, sent, now, draw));
            }
            if !contains("GLITTY_FINISHED") {
                return false;
            }
            let data = serde_json::json!({
                "ready_us": self.ready, "adapter": adapter,
                "hint_frames":self.hint_frames, "han_seen": self.han_seen, "grid": ui.size.get(), "frames": self.rows
            });
            println!("GLITTY_RESULT {data}");
            true
        })
    }
}

fn marker(value: &str) -> Option<(u32, u32, u128)> {
    let mut fields = value.split('-');
    Some((
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    ))
}
