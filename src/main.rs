#![windows_subsystem = "windows"]

use axum::{
    extract::{DefaultBodyLimit, Multipart, State},
    response::{Html, IntoResponse, Json},
    routing::{get, post},
    Router,
};
use local_ip_address::local_ip;
use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use tokio::{fs::File, io::AsyncWriteExt};
use wry::WebViewBuilder;

#[derive(Clone, Serialize)]
struct SharedItem {
    kind: String,
    name: String,
    time: String,
}

#[derive(Deserialize)]
struct TextPayload {
    text: String,
}

struct AppState {
    items: Mutex<Vec<SharedItem>>,
    download_dir: PathBuf,
    url: String,
    qr_svg: String,
}

#[tokio::main]
async fn main() {
    let download_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
    let ip = local_ip()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = 8420;
    let url = format!("http://{}:{}", ip, port);

    let code = QrCode::new(&url).unwrap();
    let qr_svg = code
        .render::<svg::Color>()
        .min_dimensions(200, 200)
        .dark_color(svg::Color("#1f2430"))
        .light_color(svg::Color("#ffffff"))
        .build();

    let state = Arc::new(AppState {
        items: Mutex::new(Vec::new()),
        download_dir,
        url: url.clone(),
        qr_svg,
    });

    let server_state = Arc::clone(&state);
    tokio::spawn(async move {
        let app = Router::new()
            .route("/", get(mobile_page).post(upload_file))
            .route("/text", post(upload_text))
            .route("/desktop", get(desktop_page))
            .route("/api/state", get(get_state))
            .layer(DefaultBodyLimit::max(5 * 1024 * 1024 * 1024))
            .with_state(server_state);

        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        axum::serve(listener, app).await.unwrap();
    });

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Skript QuickDrop")
        .with_inner_size(tao::dpi::LogicalSize::new(480.0, 720.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(400.0, 600.0))
        .build(&event_loop)
        .unwrap();

    let _webview = WebViewBuilder::new()
        .with_url(&format!("http://127.0.0.1:{}/desktop", port))
        .build(&window)
        .unwrap();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn now_str() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let h = ((secs / 3600) + 1) % 24;
    let m = (secs / 60) % 60;
    format!("{:02}:{:02}", h, m)
}

async fn get_state(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let items = state.items.lock().unwrap().clone();
    Json(serde_json::json!({
        "url": state.url,
        "qr": state.qr_svg,
        "items": items
    }))
}

async fn upload_text(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<TextPayload>,
) -> impl IntoResponse {
    let clean = payload.text.trim().to_string();
    if !clean.is_empty() {
        state.items.lock().unwrap().push(SharedItem {
            kind: "text".into(),
            name: clean,
            time: now_str(),
        });
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn upload_file(
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> Html<&'static str> {
    while let Some(mut field) = multipart.next_field().await.unwrap_or(None) {
        if let Some(file_name) = field.file_name().map(|s| s.to_string()) {
            if !file_name.is_empty() {
                let save_path = state.download_dir.join(&file_name);
                if let Ok(mut file) = File::create(&save_path).await {
                    while let Ok(Some(chunk)) = field.chunk().await {
                        let _ = file.write_all(&chunk).await;
                    }
                    state.items.lock().unwrap().push(SharedItem {
                        kind: "file".into(),
                        name: file_name,
                        time: now_str(),
                    });
                }
            }
        }
    }
    Html(MOBILE_SUCCESS_HTML)
}

async fn desktop_page() -> Html<&'static str> {
    Html(DESKTOP_HTML)
}

async fn mobile_page() -> Html<&'static str> {
    Html(MOBILE_HTML)
}

const DESKTOP_HTML: &str = r##"<!doctype html>
<html lang="fr">
<head>
<meta charset="UTF-8" />
<title>Skript QuickDrop</title>
<style>
  :root {
    --a: #7c3aed; --b: #ec4899;
    --bg: #eceef8; --panel: rgba(255, 255, 255, 0.76); --panel-solid: #ffffff;
    --txt: #1f2430; --mut: #6b7285; --line: #e0e3ee; --soft: #f7f8fc;
    --shadow: 0 12px 36px rgba(40, 40, 90, 0.12);
  }
  html[data-mode='dark'] {
    --bg: #12131c; --panel: rgba(28, 30, 43, 0.78); --panel-solid: #1c1e2b;
    --txt: #e8eaf3; --mut: #959bb2; --line: #2b2e40; --soft: #20233a;
    --shadow: 0 12px 36px rgba(0, 0, 0, 0.5);
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; height: 100vh; overflow: hidden; padding: 14px;
    font: 13.5px/1.45 'Inter', 'Segoe UI', system-ui, sans-serif; color: var(--txt);
    background:
      radial-gradient(900px 550px at 0% 0%, color-mix(in srgb, var(--a) 18%, transparent), transparent 60%),
      radial-gradient(800px 500px at 100% 100%, color-mix(in srgb, var(--b) 16%, transparent), transparent 60%),
      var(--bg);
    display: flex; flex-direction: column; gap: 12px;
  }
  #splash {
    position: fixed; inset: 0; z-index: 999; display: grid; place-items: center;
    background: inherit; transition: opacity 0.35s ease, visibility 0.35s;
  }
  #splash.out { opacity: 0; visibility: hidden; pointer-events: none; }
  .sp-card {
    width: min(360px, 86vw); padding: 28px; border-radius: 22px; text-align: center;
    background: var(--panel); border: 1px solid var(--line);
    box-shadow: var(--shadow); backdrop-filter: blur(18px) saturate(1.3);
  }
  .sp-logo { width: 76px; height: 76px; margin: 0 auto 12px; animation: float 3s ease-in-out infinite; }
  @keyframes float { 50% { transform: translateY(-4px); } }
  .sp-bar { height: 8px; border-radius: 99px; overflow: hidden; background: rgba(124,58,237,0.15); margin-top: 16px; }
  .sp-bar i {
    display: block; height: 100%; width: 100%;
    background: linear-gradient(45deg, rgba(255,255,255,0.28) 25%, transparent 25%, transparent 50%, rgba(255,255,255,0.28) 50%, rgba(255,255,255,0.28) 75%, transparent 75%) 0 0 / 16px 16px, linear-gradient(90deg, var(--a), var(--b));
    animation: stripes 0.6s linear infinite;
  }
  @keyframes stripes { to { background-position: 16px 0, 0 0; } }
  .topbar {
    display: flex; align-items: center; gap: 10px; padding: 10px 14px;
    border-radius: 16px; background: var(--panel); border: 1px solid var(--line);
    backdrop-filter: blur(16px); box-shadow: var(--shadow);
  }
  .brand-name {
    font-weight: 800; font-size: 16px;
    background: linear-gradient(120deg, var(--a), var(--b), var(--a));
    background-size: 200% 100%; -webkit-background-clip: text; background-clip: text; color: transparent;
    animation: gradFlow 3s linear infinite;
  }
  @keyframes gradFlow { to { background-position: 200% 50%; } }
  .spacer { flex: 1; }
  .btn {
    border: 1px solid var(--line); background: var(--panel-solid); color: var(--txt);
    padding: 6px 12px; border-radius: 10px; cursor: pointer; font: inherit; font-weight: 600; font-size: 12px;
    transition: transform 0.15s, background 0.2s;
  }
  .btn:hover { background: color-mix(in srgb, var(--a) 12%, var(--panel-solid)); }
  .btn:active { transform: scale(0.96); }
  .btn-primary {
    border: 0; color: #fff;
    background: linear-gradient(120deg, var(--a), var(--b), var(--a));
    background-size: 200% 100%; animation: gradFlow 2.6s linear infinite;
  }
  .qr-card {
    padding: 18px; border-radius: 18px; background: var(--panel); border: 1px solid var(--line);
    backdrop-filter: blur(16px); box-shadow: var(--shadow); text-align: center;
  }
  .qr-box {
    display: inline-block; padding: 12px; background: #fff; border-radius: 16px;
    box-shadow: 0 6px 20px rgba(0,0,0,0.08); margin: 8px 0;
  }
  .qr-box svg { display: block; width: 170px; height: 170px; }
  .url-pill {
    display: inline-flex; align-items: center; gap: 8px; padding: 5px 12px;
    border-radius: 99px; background: var(--soft); border: 1px solid var(--line);
    font: 600 12px ui-monospace, Consolas, monospace; color: var(--a);
  }
  .feed-card {
    flex: 1; min-height: 0; display: flex; flex-direction: column;
    padding: 14px; border-radius: 18px; background: var(--panel); border: 1px solid var(--line);
    backdrop-filter: blur(16px); box-shadow: var(--shadow);
  }
  .feed-title { font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.6px; color: var(--mut); margin-bottom: 10px; }
  .feed-list { flex: 1; overflow-y: auto; display: flex; flex-direction: column; gap: 8px; }
  .item {
    display: flex; align-items: center; gap: 10px; padding: 10px 12px;
    border-radius: 12px; background: var(--panel-solid); border: 1px solid var(--line);
    animation: popIn 0.25s ease;
  }
  @keyframes popIn { from { opacity: 0; transform: translateY(6px); } }
  .item-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
  .item-time { font-size: 11px; color: var(--mut); }
  .empty { text-align: center; color: var(--mut); margin: auto; font-size: 12.5px; }
</style>
</head>
<body>
  <div id="splash">
    <div class="sp-card">
      <svg class="sp-logo" viewBox="0 0 512 512">
        <defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#7c3aed"/><stop offset="100%" stop-color="#ec4899"/></linearGradient></defs>
        <rect x="24" y="24" width="464" height="464" rx="112" fill="url(#g)"/>
        <path d="M256 130v190M185 200l71-70 71 70M160 365h192" stroke="#fff" stroke-width="34" stroke-linecap="round" stroke-linejoin="round" fill="none"/>
      </svg>
      <div style="font-size:20px;font-weight:800">Skript QuickDrop</div>
      <div style="color:var(--mut);font-size:12.5px;margin-top:2px">Transfert local instantané</div>
      <div class="sp-bar"><i></i></div>
    </div>
  </div>

  <header class="topbar">
    <svg width="28" height="28" viewBox="0 0 512 512"><defs><linearGradient id="g2" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#7c3aed"/><stop offset="100%" stop-color="#ec4899"/></linearGradient></defs><rect x="24" y="24" width="464" height="464" rx="112" fill="url(#g2)"/><path d="M256 130v190M185 200l71-70 71 70M160 365h192" stroke="#fff" stroke-width="36" stroke-linecap="round" stroke-linejoin="round" fill="none"/></svg>
    <div>
      <div class="brand-name">Skript QuickDrop</div>
      <div style="font-size:11px;color:var(--mut)">Suite Skript • Réseau local</div>
    </div>
    <div class="spacer"></div>
    <button class="btn" onclick="toggleTheme()">🌓 Thème</button>
  </header>

  <section class="qr-card">
    <div style="font-weight:700;font-size:15px">Scanne avec ton téléphone</div>
    <div style="color:var(--mut);font-size:12px">Connecté au même Wi-Fi • Aucune app requise</div>
    <div class="qr-box" id="qr"></div><br/>
    <div class="url-pill" id="url">Chargement…</div>
  </section>

  <section class="feed-card">
    <div class="feed-title">📥 Reçus sur ce PC (Dossier Téléchargements)</div>
    <div class="feed-list" id="list">
      <div class="empty">En attente d'un fichier ou d'un lien…</div>
    </div>
  </section>

<script>
  if (localStorage.getItem('skript-theme') === 'dark') document.documentElement.dataset.mode = 'dark';
  function toggleTheme() {
    const dark = document.documentElement.dataset.mode === 'dark';
    document.documentElement.dataset.mode = dark ? 'light' : 'dark';
    localStorage.setItem('skript-theme', dark ? 'light' : 'dark');
  }

  let lastCount = -1;
  async function sync() {
    try {
      const res = await fetch('/api/state');
      const data = await res.json();
      document.getElementById('url').textContent = data.url;
      if (!document.getElementById('qr').innerHTML) document.getElementById('qr').innerHTML = data.qr;
      if (data.items.length !== lastCount) {
        lastCount = data.items.length;
        const list = document.getElementById('list');
        if (!data.items.length) return;
        list.innerHTML = data.items.slice().reverse().map(it => {
          const safe = it.name.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;');
          const btn = it.kind === 'text' ? '<button class="btn btn-primary" onclick="navigator.clipboard.writeText(this.dataset.t)" data-t="' + safe + '">Copier</button>' : '';
          return '<div class="item"><span>' + (it.kind === 'file' ? '📄' : '📋') + '</span><span class="item-name" title="' + safe + '">' + safe + '</span><span class="item-time">' + it.time + '</span>' + btn + '</div>';
        }).join('');
      }
    } catch (_) {}
  }
  sync();
  setInterval(sync, 1000);
  setTimeout(() => document.getElementById('splash').classList.add('out'), 750);
</script>
</body>
</html>"##;

const MOBILE_HTML: &str = r##"<!doctype html>
<html lang="fr">
<head>
<meta charset="UTF-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>Skript QuickDrop</title>
<style>
  :root { --a: #7c3aed; --b: #ec4899; --bg: #12131c; --card: rgba(28, 30, 43, 0.85); --txt: #e8eaf3; --mut: #959bb2; --line: #2b2e40; }
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100vh; padding: 20px; font: 15px/1.45 system-ui, sans-serif; color: var(--txt);
    background: radial-gradient(600px 400px at 0% 0%, rgba(124,58,237,0.28), transparent 60%), radial-gradient(600px 400px at 100% 100%, rgba(236,72,153,0.24), transparent 60%), var(--bg);
    display: flex; flex-direction: column; gap: 16px; justify-content: center;
  }
  .card { background: var(--card); border: 1px solid var(--line); border-radius: 20px; padding: 22px; backdrop-filter: blur(16px); }
  h2 { margin: 0 0 6px; font-size: 20px; background: linear-gradient(90deg, #a78bfa, #f472b6); -webkit-background-clip: text; color: transparent; }
  p { margin: 0 0 16px; color: var(--mut); font-size: 13px; }
  input[type="file"], textarea { width: 100%; padding: 12px; border-radius: 12px; border: 1px solid var(--line); background: #161824; color: #fff; font: inherit; margin-bottom: 12px; }
  button { width: 100%; padding: 14px; border: 0; border-radius: 12px; background: linear-gradient(135deg, var(--a), var(--b)); color: #fff; font-weight: 700; font-size: 15px; cursor: pointer; }
</style>
</head>
<body>
  <div class="card">
    <h2>🚀 Skript QuickDrop</h2>
    <p>Envoie des photos, vidéos ou documents vers ton PC</p>
    <form action="/" method="post" enctype="multipart/form-data">
      <input type="file" name="file" multiple required />
      <button type="submit">Envoyer les fichiers</button>
    </form>
  </div>
  <div class="card">
    <h2>📋 Envoyer un texte ou lien</h2>
    <textarea id="txt" rows="3" placeholder="Colle un lien ou un texte ici…"></textarea>
    <button type="button" onclick="sendText()">Envoyer au PC</button>
  </div>
<script>
  async function sendText() {
    const el = document.getElementById('txt');
    if (!el.value.trim()) return;
    await fetch('/text', { method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({ text: el.value }) });
    el.value = '';
    alert('✅ Envoyé sur ton PC !');
  }
</script>
</body>
</html>"##;

const MOBILE_SUCCESS_HTML: &str = r##"<!doctype html><html lang="fr"><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>body{margin:0;height:100vh;display:grid;place-items:center;text-align:center;font-family:system-ui,sans-serif;background:#12131c;color:#4ade80;padding:20px}a{display:inline-block;margin-top:18px;padding:12px 24px;border-radius:12px;background:linear-gradient(135deg,#7c3aed,#ec4899);color:#fff;text-decoration:none;font-weight:700}</style></head><body><div><h1>✅ Fichier reçu sur le PC !</h1><a href="/">Envoyer d'autres fichiers</a></div></body></html>"##;
