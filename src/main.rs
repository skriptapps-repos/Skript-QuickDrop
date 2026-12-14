#![windows_subsystem = "windows"]

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Json, Response},
    routing::{get, post},
    Router,
};
use local_ip_address::local_ip;
use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    process::Command,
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
    id: usize,
    direction: String,
    kind: String,
    name: String,
    size_str: String,
    time: String,
    #[serde(skip_serializing)]
    file_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct TextPayload {
    text: String,
    direction: Option<String>,
}

#[derive(Deserialize)]
struct ApprovePayload {
    id: usize,
    accept: bool,
}

struct PendingBatch {
    id: usize,
    sender: String,
    files: Vec<(String, u64)>,
    total_size: String,
    approved: Option<bool>,
}

struct AppState {
    items: Mutex<Vec<SharedItem>>,
    pending: Mutex<Option<PendingBatch>>,
    next_id: Mutex<usize>,
    download_dir: PathBuf,
    url: String,
    qr_svg: String,
    pc_name: String,
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} Go", b / GB)
    } else if b >= MB {
        format!("{:.1} Mo", b / MB)
    } else if b >= KB {
        format!("{:.0} Ko", b / KB)
    } else {
        format!("{} o", bytes)
    }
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

#[tokio::main]
async fn main() {
    let base_dl = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
    let download_dir = base_dl.join("Skript QuickDrop");
    let _ = fs::create_dir_all(&download_dir);

    let ip = local_ip()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = 8420;
    let url = format!("http://{}:{}", ip, port);
    let pc_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Mon PC Windows".to_string());

    let code = QrCode::new(&url).unwrap();
    let qr_svg = code
        .render::<svg::Color>()
        .min_dimensions(200, 200)
        .dark_color(svg::Color("#083344"))
        .light_color(svg::Color("#ffffff"))
        .build();

    let state = Arc::new(AppState {
        items: Mutex::new(Vec::new()),
        pending: Mutex::new(None),
        next_id: Mutex::new(1),
        download_dir,
        url: url.clone(),
        qr_svg,
        pc_name,
    });

    let server_state = Arc::clone(&state);
    tokio::spawn(async move {
        let app = Router::new()
            .route("/", get(mobile_page).post(upload_file))
            .route("/desktop", get(desktop_page))
            .route("/api/state", get(get_state))
            .route("/api/text", post(upload_text))
            .route("/api/request-upload", post(request_upload))
            .route("/api/approve", post(approve_upload))
            .route("/api/open-folder", post(open_folder))
            .route("/api/pick-files", post(pick_files))
            .route("/api/clear", post(clear_items))
            .route("/download/:id", get(download_pc_file))
            .layer(DefaultBodyLimit::max(10 * 1024 * 1024 * 1024))
            .with_state(server_state);

        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        axum::serve(listener, app).await.unwrap();
    });

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Skript QuickDrop v1.0.1")
        .with_inner_size(tao::dpi::LogicalSize::new(540.0, 780.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(430.0, 640.0))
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

async fn get_state(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let items = state.items.lock().unwrap().clone();
    let pending_json = state.pending.lock().unwrap().as_ref().map(|p| {
        serde_json::json!({
            "id": p.id,
            "sender": p.sender,
            "files": p.files.iter().map(|(n, s)| serde_json::json!({"name": n, "size": format_bytes(*s)})).collect::<Vec<_>>(),
            "total_size": p.total_size,
            "approved": p.approved
        })
    });

    Json(serde_json::json!({
        "version": "1.0.1",
        "pc_name": state.pc_name,
        "url": state.url,
        "folder": state.download_dir.to_string_lossy(),
        "qr": state.qr_svg,
        "items": items,
        "pending": pending_json
    }))
}

#[derive(Deserialize)]
struct RequestUploadPayload {
    sender: String,
    files: Vec<(String, u64)>,
}

async fn request_upload(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<RequestUploadPayload>,
) -> impl IntoResponse {
    let mut id_guard = state.next_id.lock().unwrap();
    let id = *id_guard;
    *id_guard += 1;
    drop(id_guard);

    let total: u64 = payload.files.iter().map(|(_, s)| *s).sum();
    *state.pending.lock().unwrap() = Some(PendingBatch {
        id,
        sender: payload.sender,
        files: payload.files,
        total_size: format_bytes(total),
        approved: None,
    });

    Json(serde_json::json!({ "id": id }))
}

async fn approve_upload(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<ApprovePayload>,
) -> impl IntoResponse {
    let mut guard = state.pending.lock().unwrap();
    if let Some(ref mut batch) = *guard {
        if batch.id == payload.id {
            batch.approved = Some(payload.accept);
            if !payload.accept {
                *guard = None;
            }
        }
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn upload_text(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<TextPayload>,
) -> impl IntoResponse {
    let clean = payload.text.trim().to_string();
    if !clean.is_empty() {
        let mut id_guard = state.next_id.lock().unwrap();
        let id = *id_guard;
        *id_guard += 1;
        drop(id_guard);

        let size_str = format_bytes(clean.len() as u64);
        state.items.lock().unwrap().push(SharedItem {
            id,
            direction: payload.direction.unwrap_or_else(|| "to_pc".into()),
            kind: "text".into(),
            name: clean,
            size_str,
            time: now_str(),
            file_path: None,
        });
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn upload_file(
    State(state): State<Arc<AppState>>,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let approved = state
        .pending
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|p| p.approved)
        .unwrap_or(true);

    if !approved {
        return (StatusCode::FORBIDDEN, "Transfert refusé par le PC").into_response();
    }

    while let Some(mut field) = multipart.next_field().await.unwrap_or(None) {
        if let Some(file_name) = field.file_name().map(|s| s.to_string()) {
            if !file_name.is_empty() {
                let save_path = state.download_dir.join(&file_name);
                let mut written: u64 = 0;
                if let Ok(mut file) = File::create(&save_path).await {
                    while let Ok(Some(chunk)) = field.chunk().await {
                        written += chunk.len() as u64;
                        let _ = file.write_all(&chunk).await;
                    }
                    let mut id_guard = state.next_id.lock().unwrap();
                    let id = *id_guard;
                    *id_guard += 1;
                    drop(id_guard);

                    state.items.lock().unwrap().push(SharedItem {
                        id,
                        direction: "to_pc".into(),
                        kind: "file".into(),
                        name: file_name,
                        size_str: format_bytes(written),
                        time: now_str(),
                        file_path: Some(save_path),
                    });
                }
            }
        }
    }
    *state.pending.lock().unwrap() = None;
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn open_folder(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let _ = Command::new("explorer").arg(&state.download_dir).spawn();
    Json(serde_json::json!({ "ok": true }))
}

async fn pick_files(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let picked = tokio::task::spawn_blocking(|| rfd::FileDialog::new().pick_files())
        .await
        .unwrap_or(None);

    if let Some(paths) = picked {
        for path in paths {
            if let Ok(meta) = fs::metadata(&path) {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Fichier".into());
                let mut id_guard = state.next_id.lock().unwrap();
                let id = *id_guard;
                *id_guard += 1;
                drop(id_guard);

                state.items.lock().unwrap().push(SharedItem {
                    id,
                    direction: "to_phone".into(),
                    kind: "file".into(),
                    name,
                    size_str: format_bytes(meta.len()),
                    time: now_str(),
                    file_path: Some(path),
                });
            }
        }
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn clear_items(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.items.lock().unwrap().clear();
    Json(serde_json::json!({ "ok": true }))
}

async fn download_pc_file(
    State(state): State<Arc<AppState>>,
    Path(id): Path<usize>,
) -> impl IntoResponse {
    let target = state
        .items
        .lock()
        .unwrap()
        .iter()
        .find(|it| it.id == id)
        .cloned();

    if let Some(item) = target {
        if let Some(path) = item.file_path {
            if let Ok(bytes) = tokio::fs::read(&path).await {
                let disp = format!("attachment; filename="{}"", item.name.replace('"', ""));
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .header(header::CONTENT_DISPOSITION, disp)
                    .body(Body::from(bytes))
                    .unwrap();
            }
        }
    }
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("Fichier introuvable"))
        .unwrap()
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
    --a: #0284c7; --b: #06b6d4; --c: #10b981;
    --bg: #eaf4f8; --panel: rgba(255, 255, 255, 0.78); --panel-solid: #ffffff;
    --txt: #0f172a; --mut: #64748b; --line: #d8e6ee; --soft: #f1f8fb;
    --shadow: 0 12px 36px rgba(8, 51, 68, 0.12);
  }
  html[data-mode='dark'] {
    --bg: #0b131b; --panel: rgba(19, 30, 42, 0.80); --panel-solid: #131e2a;
    --txt: #e6f1f5; --mut: #8ca3b5; --line: #213447; --soft: #172534;
    --shadow: 0 12px 36px rgba(0, 0, 0, 0.55);
  }
  * { box-sizing: border-box; }
  body {
    margin: 0; height: 100vh; overflow: hidden; padding: 14px 14px 36px;
    font: 13.5px/1.45 'Inter', 'Segoe UI', system-ui, sans-serif; color: var(--txt);
    background:
      radial-gradient(900px 550px at 0% 0%, color-mix(in srgb, var(--a) 22%, transparent), transparent 60%),
      radial-gradient(800px 500px at 100% 100%, color-mix(in srgb, var(--c) 18%, transparent), transparent 60%),
      var(--bg);
    display: flex; flex-direction: column; gap: 11px;
    transition: background 0.3s ease, color 0.3s ease;
  }

  /* Splashscreen */
  #splash {
    position: fixed; inset: 0; z-index: 999; display: grid; place-items: center;
    background: inherit; transition: opacity 0.4s ease, visibility 0.4s;
  }
  #splash.out { opacity: 0; visibility: hidden; pointer-events: none; }
  .sp-card {
    width: min(360px, 86vw); padding: 28px; border-radius: 24px; text-align: center;
    background: var(--panel); border: 1px solid var(--line);
    box-shadow: var(--shadow); backdrop-filter: blur(18px) saturate(1.3);
    animation: cardPop 0.45s cubic-bezier(0.22, 1, 0.36, 1);
  }
  @keyframes cardPop { from { opacity: 0; transform: scale(0.92) translateY(12px); } }
  .sp-logo { width: 78px; height: 78px; margin: 0 auto 12px; animation: float 2.8s ease-in-out infinite; }
  @keyframes float { 50% { transform: translateY(-6px) scale(1.03); } }
  .sp-bar { height: 8px; border-radius: 99px; overflow: hidden; background: rgba(6,182,212,0.16); margin-top: 16px; }
  .sp-bar i {
    display: block; height: 100%; width: 100%;
    background: linear-gradient(45deg, rgba(255,255,255,0.3) 25%, transparent 25%, transparent 50%, rgba(255,255,255,0.3) 50%, rgba(255,255,255,0.3) 75%, transparent 75%) 0 0 / 16px 16px, linear-gradient(90deg, var(--a), var(--b), var(--c));
    animation: stripes 0.55s linear infinite;
  }
  @keyframes stripes { to { background-position: 16px 0, 0 0; } }

  /* Cards & Hovers */
  .card {
    border-radius: 18px; background: var(--panel); border: 1px solid var(--line);
    backdrop-filter: blur(16px) saturate(1.2); box-shadow: var(--shadow);
    transition: transform 0.22s cubic-bezier(0.22, 1, 0.36, 1), box-shadow 0.22s ease, border-color 0.22s ease;
  }
  .card:hover {
    border-color: color-mix(in srgb, var(--b) 45%, var(--line));
    box-shadow: 0 16px 40px rgba(6, 182, 212, 0.16);
  }

  .topbar { display: flex; align-items: center; gap: 10px; padding: 10px 14px; }
  .logo-spin { transition: transform 0.35s cubic-bezier(0.34, 1.56, 0.64, 1); cursor: pointer; }
  .logo-spin:hover { transform: rotate(-8deg) scale(1.08); }
  .brand-name {
    font-weight: 800; font-size: 16px;
    background: linear-gradient(120deg, var(--a), var(--b), var(--c), var(--a));
    background-size: 220% 100%; -webkit-background-clip: text; background-clip: text; color: transparent;
    animation: gradFlow 3.2s linear infinite;
  }
  @keyframes gradFlow { to { background-position: 220% 50%; } }
  .spacer { flex: 1; }

  /* Boutons avec animations et reflets */
  .btn {
    position: relative; overflow: hidden;
    border: 1px solid var(--line); background: var(--panel-solid); color: var(--txt);
    padding: 7px 12px; border-radius: 11px; cursor: pointer; font: inherit; font-weight: 600; font-size: 12px;
    display: inline-flex; align-items: center; gap: 6px;
    transition: transform 0.18s cubic-bezier(0.34, 1.56, 0.64, 1), background 0.2s, border-color 0.2s, box-shadow 0.2s;
  }
  .btn:hover {
    transform: translateY(-2px);
    border-color: var(--b);
    background: color-mix(in srgb, var(--b) 12%, var(--panel-solid));
    box-shadow: 0 6px 16px rgba(6, 182, 212, 0.18);
  }
  .btn:active { transform: translateY(0) scale(0.95); }
  .btn-primary {
    border: 0; color: #fff;
    background: linear-gradient(120deg, var(--a), var(--b), var(--c), var(--a));
    background-size: 220% 100%; animation: gradFlow 2.8s linear infinite;
  }
  .btn-primary:hover {
    box-shadow: 0 8px 22px rgba(6, 182, 212, 0.35);
    filter: brightness(1.06);
  }
  .btn-danger:hover { border-color: #ef4444; color: #ef4444; background: rgba(239, 68, 68, 0.1); }

  /* Zone QR + Actions rapides */
  .hero { display: grid; grid-template-columns: auto 1fr; gap: 16px; padding: 14px; align-items: center; }
  .qr-wrap {
    position: relative; padding: 10px; background: #fff; border-radius: 16px;
    box-shadow: 0 8px 24px rgba(0,0,0,0.08);
    transition: transform 0.28s cubic-bezier(0.34, 1.56, 0.64, 1);
  }
  .qr-wrap:hover { transform: scale(1.04) rotate(1deg); }
  .qr-wrap svg { display: block; width: 138px; height: 138px; }
  .pulse-dot {
    display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--c);
    box-shadow: 0 0 0 0 rgba(16, 185, 129, 0.7); animation: pulse 1.8s infinite;
  }
  @keyframes pulse { 70% { box-shadow: 0 0 0 8px rgba(16, 185, 129, 0); } 100% { box-shadow: 0 0 0 0 rgba(16, 185, 129, 0); } }
  .url-pill {
    display: inline-flex; align-items: center; gap: 6px; padding: 5px 10px; margin-top: 6px;
    border-radius: 99px; background: var(--soft); border: 1px solid var(--line);
    font: 600 11.5px ui-monospace, Consolas, monospace; color: var(--a); cursor: pointer;
    transition: transform 0.15s, border-color 0.2s;
  }
  .url-pill:hover { transform: scale(1.03); border-color: var(--b); }

  /* Barre d'actions PC -> Téléphone */
  .actions-bar { display: flex; gap: 8px; flex-wrap: wrap; padding: 10px 12px; }
  .quick-text {
    display: flex; gap: 6px; width: 100%; margin-top: 2px;
  }
  .quick-text input {
    flex: 1; padding: 7px 11px; border-radius: 10px; border: 1px solid var(--line);
    background: var(--panel-solid); color: var(--txt); font: inherit; font-size: 12.5px; outline: none;
    transition: border-color 0.2s, box-shadow 0.2s;
  }
  .quick-text input:focus { border-color: var(--b); box-shadow: 0 0 0 3px rgba(6, 182, 212, 0.16); }

  /* Flux des fichiers */
  .feed-card { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 12px 14px; }
  .feed-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
  .feed-title { font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.6px; color: var(--mut); }
  .feed-list { flex: 1; overflow-y: auto; display: flex; flex-direction: column; gap: 8px; padding-right: 2px; }
  .item {
    display: flex; align-items: center; gap: 10px; padding: 10px 12px;
    border-radius: 13px; background: var(--panel-solid); border: 1px solid var(--line);
    animation: slideUp 0.28s cubic-bezier(0.22, 1, 0.36, 1);
    transition: transform 0.18s ease, border-color 0.2s, box-shadow 0.2s;
  }
  .item:hover {
    transform: translateX(3px);
    border-color: var(--b);
    box-shadow: 0 4px 14px rgba(6, 182, 212, 0.12);
  }
  @keyframes slideUp { from { opacity: 0; transform: translateY(10px) scale(0.98); } }
  .item-info { flex: 1; min-width: 0; }
  .item-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; font-size: 13px; }
  .item-meta { display: flex; align-items: center; gap: 6px; font-size: 11px; color: var(--mut); margin-top: 2px; }
  .badge {
    padding: 1px 7px; border-radius: 99px; font-weight: 700; font-size: 10.5px;
    background: color-mix(in srgb, var(--b) 15%, transparent); color: var(--a);
  }
  .badge-out { background: color-mix(in srgb, var(--c) 16%, transparent); color: var(--c); }
  .empty { text-align: center; color: var(--mut); margin: auto; font-size: 12.5px; }

  /* Modale de validation avant réception */
  #modal {
    position: fixed; inset: 0; z-index: 900; display: none; place-items: center;
    background: rgba(8, 20, 32, 0.55); backdrop-filter: blur(8px);
    animation: fadeIn 0.2s ease;
  }
  #modal.show { display: grid; }
  @keyframes fadeIn { from { opacity: 0; } }
  .modal-box {
    width: min(390px, 90vw); padding: 22px; border-radius: 22px;
    background: var(--panel-solid); border: 1px solid var(--b);
    box-shadow: 0 20px 50px rgba(0, 0, 0, 0.35);
    animation: cardPop 0.28s cubic-bezier(0.34, 1.56, 0.64, 1);
  }
  .modal-files {
    max-height: 130px; overflow-y: auto; margin: 12px 0; padding: 8px 10px;
    border-radius: 12px; background: var(--soft); border: 1px solid var(--line); font-size: 12px;
  }

  /* Pied de page avec version en bas à gauche */
  .footer-bar {
    position: fixed; bottom: 0; left: 0; right: 0; height: 28px; padding: 0 14px;
    display: flex; align-items: center; justify-content: space-between;
    font-size: 11px; color: var(--mut);
    background: var(--panel); border-top: 1px solid var(--line); backdrop-filter: blur(12px);
  }
  .ver-pill {
    font-weight: 700; color: var(--a);
    background: color-mix(in srgb, var(--b) 14%, transparent);
    padding: 1px 8px; border-radius: 99px;
  }
</style>
</head>
<body>
  <div id="splash">
    <div class="sp-card">
      <svg class="sp-logo" viewBox="0 0 512 512">
        <defs>
          <linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#0284c7"/><stop offset="50%" stop-color="#06b6d4"/><stop offset="100%" stop-color="#10b981"/></linearGradient>
        </defs>
        <rect x="24" y="24" width="464" height="464" rx="112" fill="url(#g)"/>
        <rect x="118" y="118" width="256" height="268" rx="34" fill="#fff"/>
        <path d="M 246 296 V 196 M 208 232 L 246 194 L 284 232" fill="none" stroke="#0284c7" stroke-width="20" stroke-linecap="round" stroke-linejoin="round"/>
        <circle cx="338" cy="332" r="52" fill="#083344" stroke="#fff" stroke-width="6"/>
        <polygon points="342,306 320,336 338,336 332,358 356,328 338,328" fill="#34d399"/>
      </svg>
      <div style="font-size:20px;font-weight:800">Skript QuickDrop</div>
      <div style="color:var(--mut);font-size:12px;margin-top:2px">Transfert local ultra-rapide • v1.0.1</div>
      <div class="sp-bar"><i></i></div>
    </div>
  </div>

  <!-- Modale de validation avant réception -->
  <div id="modal">
    <div class="modal-box">
      <div style="display:flex;align-items:center;gap:8px;font-weight:800;font-size:16px">
        <span>🛡️</span><span>Demande de transfert entrant</span>
      </div>
      <div style="font-size:12.5px;color:var(--mut);margin-top:4px">
        <b id="mSender" style="color:var(--txt)">Téléphone</b> souhaite t'envoyer <b id="mTotal" style="color:var(--a)">0 Mo</b> :
      </div>
      <div class="modal-files" id="mFiles"></div>
      <div style="display:flex;gap:8px;justify-content:flex-end">
        <button class="btn btn-danger" onclick="decide(false)">✕ Refuser</button>
        <button class="btn btn-primary" onclick="decide(true)">✓ Accepter et recevoir</button>
      </div>
    </div>
  </div>

  <header class="card topbar">
    <svg class="logo-spin" width="32" height="32" viewBox="0 0 512 512">
      <defs><linearGradient id="g2" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#0284c7"/><stop offset="50%" stop-color="#06b6d4"/><stop offset="100%" stop-color="#10b981"/></linearGradient></defs>
      <rect x="24" y="24" width="464" height="464" rx="112" fill="url(#g2)"/>
      <rect x="118" y="118" width="256" height="268" rx="34" fill="#fff"/>
      <path d="M 246 296 V 196 M 208 232 L 246 194 L 284 232" fill="none" stroke="#0284c7" stroke-width="22" stroke-linecap="round" stroke-linejoin="round"/>
      <circle cx="338" cy="332" r="52" fill="#083344" stroke="#fff" stroke-width="6"/>
      <polygon points="342,306 320,336 338,336 332,358 356,328 338,328" fill="#34d399"/>
    </svg>
    <div>
      <div class="brand-name">Skript QuickDrop</div>
      <div style="font-size:11px;color:var(--mut);display:flex;align-items:center;gap:6px">
        <span class="pulse-dot"></span><span id="pcName">En ligne sur le Wi-Fi</span>
      </div>
    </div>
    <div class="spacer"></div>
    <button class="btn" onclick="openFolder()" title="Ouvrir Téléchargements\Skript QuickDrop">📂 Ouvrir le dossier</button>
    <button class="btn" onclick="toggleTheme()" title="Changer de thème">🌓</button>
  </header>

  <section class="card hero">
    <div class="qr-wrap" id="qr"></div>
    <div>
      <div style="font-weight:800;font-size:15px">Connecte ton téléphone</div>
      <div style="color:var(--mut);font-size:12px;margin-top:3px">Scanne ce QR Code avec l'appareil photo (même réseau Wi-Fi) pour envoyer ou récupérer des fichiers.</div>
      <div class="url-pill" id="url" onclick="copyUrl()" title="Cliquer pour copier l'adresse">Chargement…</div>
    </div>
  </section>

  <section class="card actions-bar">
    <button class="btn btn-primary" onclick="pickFiles()">📤 Envoyer des fichiers vers le téléphone</button>
    <div class="spacer"></div>
    <button class="btn btn-danger" onclick="clearHistory()">🗑️ Vider la liste</button>
    <div class="quick-text">
      <input id="pcText" placeholder="Envoyer un lien ou un texte au téléphone…" onkeydown="if(event.key==='Enter')sendPcText()" />
      <button class="btn btn-primary" onclick="sendPcText()">Envoyer</button>
    </div>
  </section>

  <section class="card feed-card">
    <div class="feed-head">
      <span class="feed-title">⚡ Activité récente (Taille & Statut)</span>
      <span style="font-size:11px;color:var(--mut)" id="countLbl">0 élément</span>
    </div>
    <div class="feed-list" id="list">
      <div class="empty">Aucun transfert pour l'instant.<br/>Scanne le QR Code ou partage un fichier !</div>
    </div>
  </section>

  <footer class="footer-bar">
    <span class="ver-pill">v1.0.1</span>
    <span>Dossier : Téléchargements \ Skript QuickDrop</span>
  </footer>

<script>
  if (localStorage.getItem('skript-theme') === 'dark') document.documentElement.dataset.mode = 'dark';
  function toggleTheme() {
    const dark = document.documentElement.dataset.mode === 'dark';
    document.documentElement.dataset.mode = dark ? 'light' : 'dark';
    localStorage.setItem('skript-theme', dark ? 'light' : 'dark');
  }

  let currentUrl = '';
  let pendingId = null;
  let lastHash = '';

  function copyUrl() {
    if (!currentUrl) return;
    navigator.clipboard.writeText(currentUrl);
    const el = document.getElementById('url');
    el.textContent = '✅ Lien copié !';
    setTimeout(() => el.textContent = currentUrl, 1200);
  }

  async function openFolder() { await fetch('/api/open-folder', { method: 'POST' }); }
  async function pickFiles() { await fetch('/api/pick-files', { method: 'POST' }); sync(); }
  async function clearHistory() { await fetch('/api/clear', { method: 'POST' }); sync(); }

  async function sendPcText() {
    const inp = document.getElementById('pcText');
    if (!inp.value.trim()) return;
    await fetch('/api/text', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text: inp.value, direction: 'to_phone' })
    });
    inp.value = '';
    sync();
  }

  async function decide(accept) {
    if (pendingId === null) return;
    await fetch('/api/approve', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ id: pendingId, accept })
    });
    pendingId = null;
    document.getElementById('modal').classList.remove('show');
    sync();
  }

  async function sync() {
    try {
      const res = await fetch('/api/state');
      const data = await res.json();
      currentUrl = data.url;
      document.getElementById('pcName').textContent = data.pc_name + ' • Prêt';
      if (document.getElementById('url').textContent !== '✅ Lien copié !') {
        document.getElementById('url').textContent = data.url;
      }
      if (!document.getElementById('qr').innerHTML) document.getElementById('qr').innerHTML = data.qr;

      // Gestion de la validation avant réception
      const modal = document.getElementById('modal');
      if (data.pending && data.pending.approved === null) {
        pendingId = data.pending.id;
        document.getElementById('mSender').textContent = data.pending.sender || 'Téléphone';
        document.getElementById('mTotal').textContent = data.pending.total_size;
        document.getElementById('mFiles').innerHTML = data.pending.files
          .map(f => `<div style="display:flex;justify-content:space-between;padding:3px 0"><span>📄 ${f.name}</span><b>${f.size}</b></div>`)
          .join('');
        modal.classList.add('show');
      } else {
        modal.classList.remove('show');
      }

      const hash = JSON.stringify(data.items);
      if (hash !== lastHash) {
        lastHash = hash;
        document.getElementById('countLbl').textContent = data.items.length + (data.items.length > 1 ? ' éléments' : ' élément');
        const list = document.getElementById('list');
        if (!data.items.length) {
          list.innerHTML = `<div class="empty">Aucun transfert pour l'instant.<br/>Scanne le QR Code ou partage un fichier !</div>`;
          return;
        }
        list.innerHTML = data.items.slice().reverse().map(it => {
          const safe = it.name.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;');
          const isOut = it.direction === 'to_phone';
          const dirBadge = isOut
            ? `<span class="badge badge-out">PC → Mobile</span>`
            : `<span class="badge">Mobile → PC</span>`;
          const actionBtn = it.kind === 'text'
            ? `<button class="btn btn-primary" onclick="navigator.clipboard.writeText(this.dataset.t)" data-t="${safe}">Copier</button>`
            : (isOut ? `<span style="font-size:11px;color:var(--c);font-weight:700">Prêt sur mobile</span>` : `<button class="btn" onclick="openFolder()">📂</button>`);
          return `
            <div class="item">
              <span style="font-size:20px">${it.kind === 'file' ? '📄' : '📋'}</span>
              <div class="item-info">
                <div class="item-name" title="${safe}">${safe}</div>
                <div class="item-meta">${dirBadge}<span>•</span><b>${it.size_str}</b><span>•</span><span>${it.time}</span></div>
              </div>
              ${actionBtn}
            </div>`;
        }).join('');
      }
    } catch (_) {}
  }

  sync();
  setInterval(sync, 900);
  setTimeout(() => document.getElementById('splash').classList.add('out'), 800);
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
  :root { --a: #0284c7; --b: #06b6d4; --c: #10b981; --bg: #0b131b; --card: rgba(19, 30, 42, 0.86); --txt: #e6f1f5; --mut: #8ca3b5; --line: #213447; }
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100vh; padding: 18px 18px 40px; font: 15px/1.45 system-ui, sans-serif; color: var(--txt);
    background: radial-gradient(600px 400px at 0% 0%, rgba(2,132,199,0.3), transparent 60%), radial-gradient(600px 400px at 100% 100%, rgba(16,185,129,0.24), transparent 60%), var(--bg);
    display: flex; flex-direction: column; gap: 14px;
  }
  .card { background: var(--card); border: 1px solid var(--line); border-radius: 20px; padding: 18px; backdrop-filter: blur(16px); }
  h2 { margin: 0 0 4px; font-size: 18px; background: linear-gradient(90deg, #38bdf8, #34d399); -webkit-background-clip: text; color: transparent; }
  p { margin: 0 0 12px; color: var(--mut); font-size: 13px; }
  .dropzone {
    border: 2px dashed var(--b); border-radius: 16px; padding: 20px; text-align: center;
    background: rgba(6, 182, 212, 0.08); cursor: pointer; margin-bottom: 12px;
  }
  textarea { width: 100%; padding: 12px; border-radius: 12px; border: 1px solid var(--line); background: #0f1924; color: #fff; font: inherit; margin-bottom: 10px; }
  button, .dl-btn {
    display: inline-block; width: 100%; padding: 13px; border: 0; border-radius: 12px; text-align: center; text-decoration: none;
    background: linear-gradient(135deg, var(--a), var(--b), var(--c)); color: #fff; font-weight: 700; font-size: 15px; cursor: pointer;
  }
  .file-preview { font-size: 13px; color: var(--mut); margin-bottom: 10px; }
  .item { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 10px; border-radius: 12px; background: #0f1924; border: 1px solid var(--line); margin-top: 8px; }
  .progress { height: 8px; border-radius: 99px; background: #172534; overflow: hidden; margin-top: 10px; display: none; }
  .progress i { display: block; height: 100%; width: 0%; background: linear-gradient(90deg, var(--b), var(--c)); transition: width 0.2s; }
  .ver { position: fixed; bottom: 8px; left: 14px; font-size: 11px; color: var(--mut); }
</style>
</head>
<body>
  <div class="card">
    <h2>⚡ Skript QuickDrop</h2>
    <p id="pcTitle">Connecté au PC • Transfert Wi-Fi direct</p>
    <div class="dropzone" onclick="document.getElementById('fileInp').click()">
      <div style="font-size:28px">📁</div>
      <div style="font-weight:700;margin-top:4px">Choisir des photos, vidéos ou fichiers</div>
      <div style="font-size:12px;color:var(--mut)">Aucune limite de taille • Qualité originale</div>
    </div>
    <input id="fileInp" type="file" multiple style="display:none" onchange="previewFiles()" />
    <div class="file-preview" id="preview"></div>
    <button type="button" onclick="startTransfer()">Envoyer vers le PC</button>
    <div class="progress" id="progWrap"><i id="progBar"></i></div>
    <div id="status" style="font-size:13px;margin-top:8px;text-align:center;color:#34d399"></div>
  </div>

  <div class="card">
    <h2>📋 Envoyer un lien ou texte</h2>
    <textarea id="txt" rows="2" placeholder="Colle un lien ou un message ici…"></textarea>
    <button type="button" onclick="sendText()">Envoyer au PC</button>
  </div>

  <div class="card">
    <h2>📥 Partagés par le PC</h2>
    <p>Fichiers et textes envoyés depuis ton ordinateur</p>
    <div id="pcItems"><div style="color:var(--mut);font-size:13px">Rien pour le moment…</div></div>
  </div>

  <div class="ver">v1.0.1</div>

<script>
  function fmtSize(b) {
    if (b >= 1073741824) return (b/1073741824).toFixed(2) + ' Go';
    if (b >= 1048576) return (b/1048576).toFixed(1) + ' Mo';
    if (b >= 1024) return Math.round(b/1024) + ' Ko';
    return b + ' o';
  }

  function previewFiles() {
    const files = document.getElementById('fileInp').files;
    if (!files.length) return;
    let total = 0;
    const lines = [];
    for (const f of files) {
      total += f.size;
      lines.push(`• ${f.name} (<b>${fmtSize(f.size)}</b>)`);
    }
    document.getElementById('preview').innerHTML = lines.join('<br/>') + `<br/><div style="margin-top:6px;color:#38bdf8">Total : <b>${fmtSize(total)}</b></div>`;
  }

  async function startTransfer() {
    const files = document.getElementById('fileInp').files;
    if (!files.length) return alert('Choisis au moins un fichier !');
    const st = document.getElementById('status');
    st.style.color = '#38bdf8';
    st.textContent = '⏳ En attente de validation sur le PC…';

    const meta = Array.from(files).map(f => [f.name, f.size]);
    const reqRes = await fetch('/api/request-upload', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sender: navigator.platform || 'Téléphone', files: meta })
    });
    const { id } = await reqRes.json();

    // Attendre que le PC accepte ou refuse
    while (true) {
      await new Promise(r => setTimeout(r, 700));
      const sRes = await fetch('/api/state');
      const state = await sRes.json();
      if (!state.pending || state.pending.id !== id) {
        st.style.color = '#ef4444';
        st.textContent = '❌ Transfert refusé par le PC.';
        return;
      }
      if (state.pending.approved === true) break;
    }

    // Envoi réel avec barre de progression
    st.textContent = '🚀 Envoi en cours…';
    const wrap = document.getElementById('progWrap');
    const bar = document.getElementById('progBar');
    wrap.style.display = 'block';
    bar.style.width = '0%';

    const fd = new FormData();
    for (const f of files) fd.append('file', f);

    const xhr = new XMLHttpRequest();
    xhr.open('POST', '/');
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) bar.style.width = Math.round((e.loaded / e.total) * 100) + '%';
    };
    xhr.onload = () => {
      st.style.color = '#34d399';
      st.textContent = '✅ Fichiers reçus dans Téléchargements\Skript QuickDrop !';
      document.getElementById('fileInp').value = '';
      document.getElementById('preview').innerHTML = '';
      setTimeout(() => { wrap.style.display = 'none'; }, 1500);
    };
    xhr.send(fd);
  }

  async function sendText() {
    const el = document.getElementById('txt');
    if (!el.value.trim()) return;
    await fetch('/api/text', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text: el.value, direction: 'to_pc' })
    });
    el.value = '';
    document.getElementById('status').textContent = '✅ Texte envoyé au PC !';
  }

  async function refreshMobile() {
    try {
      const res = await fetch('/api/state');
      const data = await res.json();
      document.getElementById('pcTitle').textContent = 'Connecté à ' + data.pc_name;
      const fromPc = data.items.filter(i => i.direction === 'to_phone').reverse();
      const box = document.getElementById('pcItems');
      if (!fromPc.length) return;
      box.innerHTML = fromPc.map(it => {
        if (it.kind === 'file') {
          return `<div class="item"><div style="min-width:0;flex:1"><div style="font-weight:700;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">📄 ${it.name}</div><div style="font-size:12px;color:var(--mut)">${it.size_str}</div></div><a class="dl-btn" style="width:auto;padding:8px 14px;font-size:13px" href="/download/${it.id}">Télécharger</a></div>`;
        }
        return `<div class="item"><div style="min-width:0;flex:1;word-break:break-all">📋 ${it.name}</div><button style="width:auto;padding:8px 12px;font-size:13px" onclick="navigator.clipboard.writeText(${JSON.stringify(it.name)})">Copier</button></div>`;
      }).join('');
    } catch (_) {}
  }

  refreshMobile();
  setInterval(refreshMobile, 1500);
</script>
</body>
</html>"##;
