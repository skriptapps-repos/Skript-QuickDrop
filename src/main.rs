#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod icon;
mod radar;

use axum::{
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path as UrlPath, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        Html, IntoResponse, Json, Response,
    },
    routing::{get, post},
    Extension, Router,
};
use local_ip_address::local_ip;
use mdns_sd::{ServiceDaemon, ServiceInfo};
use qrcode::{render::svg, QrCode};
use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    convert::Infallible,
    fs,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tao::{
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Icon, WindowBuilder},
};
use tokio::{fs::File, io::AsyncWriteExt, sync::broadcast};
use tokio_util::io::ReaderStream;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    MouseButton, TrayIconBuilder, TrayIconEvent,
};
use wry::{DragDropEvent, WebContext, WebViewBuilder};

const VERSION: &str = "1.2.0";
const PORT: u16 = 8420;
const BUG_URL: &str = "https://skript-apps.vercel.app/bug?app=skript-quickdrop";
const DOWNLOAD_URL: &str = "https://skript-apps.vercel.app/changelogs?app=skript-quickdrop";
const MAX_TEXT: usize = 5000;
const MAX_UPLOAD: u64 = 10 * 1024 * 1024 * 1024;

// ───────────────────────────── Données ─────────────────────────────

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    profile: String,
    anim: String,
    blur: u8,
    opacity: u8,
    grad_hover: bool,
    theme: String,
    accent: String,
    corners: String,
    download_dir: Option<String>,
    confirm: bool,
    auto_copy: bool,
    token: bool,
    tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profile: "auto".into(),
            anim: "normal".into(),
            blur: 16,
            opacity: 72,
            grad_hover: true,
            theme: "light".into(),
            accent: "cyan".into(),
            corners: "normal".into(),
            download_dir: None,
            confirm: true,
            auto_copy: false,
            token: true,
            tray: false,
        }
    }
}

#[derive(Clone, Serialize)]
struct SharedItem {
    id: usize,
    direction: &'static str,
    kind: &'static str,
    name: String,
    size_str: String,
    time: String,
    #[serde(skip_serializing)]
    file_path: Option<PathBuf>,
}

struct Batch {
    id: usize,
    sender: String,
    files: Vec<(String, u64)>,
    approved: Option<bool>,
    uploading: bool,
    created: Instant,
}

#[derive(Default)]
struct Store {
    items: Vec<SharedItem>,
    batches: Vec<Batch>,
    last_id: usize,
}

impl Store {
    fn next_id(&mut self) -> usize {
        self.last_id += 1;
        self.last_id
    }
}

struct AppState {
    store: Mutex<Store>,
    settings: Mutex<Settings>,
    events: broadcast::Sender<()>,
    portable: bool,
    token: String,
    pc_name: String,
    config_dir: PathBuf,
    temp_dir: PathBuf,
}

type Shared = Arc<AppState>;

/// Indique si la requête vient de la fenêtre desktop et si elle porte le bon jeton.
#[derive(Clone, Copy)]
struct Client {
    local: bool,
    has_token: bool,
}

impl AppState {
    fn changed(&self) {
        let _ = self.events.send(());
    }

    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    fn download_dir(&self) -> PathBuf {
        self.settings()
            .download_dir
            .map(PathBuf::from)
            .unwrap_or_else(default_download_dir)
    }

    fn save_settings(&self, settings: Settings) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(&settings)?;
        *self.settings.lock().unwrap() = settings;
        fs::create_dir_all(&self.config_dir)?;
        fs::write(self.config_dir.join("settings.json"), data)?;
        self.changed();
        Ok(())
    }

    fn add_item(&self, direction: &'static str, kind: &'static str, name: String, size: u64, path: Option<PathBuf>) {
        let mut store = self.store.lock().unwrap();
        let id = store.next_id();
        store.items.push(SharedItem {
            id,
            direction,
            kind,
            name,
            size_str: format_bytes(size),
            time: now_str(),
            file_path: path,
        });
        drop(store);
        self.changed();
    }
}

fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Skript QuickDrop")
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.2} Go", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.1} Mo", b / (KB * KB))
    } else if b >= KB {
        format!("{:.0} Ko", b / KB)
    } else {
        format!("{bytes} o")
    }
}

fn now_str() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

// ───────────────────────────── Fichiers ─────────────────────────────

/// Garde uniquement le nom de fichier, sans caractère interdit ni nom réservé Windows.
fn sanitize_name(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let base = Path::new(&normalized)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clean: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    let stem = clean.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if clean.is_empty() {
        "Fichier".into()
    } else if reserved {
        format!("_{clean}")
    } else {
        clean
    }
}

/// « nom.ext », puis « nom (2).ext », « nom (3).ext »…
fn numbered_name(name: &str, n: u32) -> String {
    if n < 2 {
        return name.to_string();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
        _ => format!("{name} ({n})"),
    }
}

/// Réserve atomiquement un nom libre dans le dossier.
fn create_unique(dir: &Path, name: &str) -> io::Result<(fs::File, PathBuf)> {
    fs::create_dir_all(dir)?;
    for n in 1..10_000 {
        let path = dir.join(numbered_name(name, n));
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "trop de doublons"))
}

fn zip_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true)
}

fn zip_add_file<W: io::Write + io::Seek>(zip: &mut zip::ZipWriter<W>, name: String, path: &Path) -> io::Result<()> {
    let mut source = fs::File::open(path)?;
    zip.start_file(name, zip_options())?;
    io::copy(&mut source, zip)?;
    Ok(())
}

fn zip_add_dir<W: io::Write + io::Seek>(zip: &mut zip::ZipWriter<W>, dir: &Path, prefix: &str) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type()?; // les liens symboliques sont ignorés
        if kind.is_dir() {
            zip.add_directory(format!("{name}/"), zip_options())?;
            zip_add_dir(zip, &entry.path(), &name)?;
        } else if kind.is_file() {
            zip_add_file(zip, name, &entry.path())?;
        }
    }
    Ok(())
}

/// Partage des fichiers ou dossiers du PC vers le mobile (bloquant).
fn share_paths(state: &AppState, paths: Vec<PathBuf>) {
    for path in paths {
        let name = sanitize_name(&path.file_name().unwrap_or_default().to_string_lossy());
        if path.is_dir() {
            let result = (|| -> io::Result<PathBuf> {
                let (file, out) = create_unique(&state.temp_dir, &format!("{name}.zip"))?;
                let mut zip = zip::ZipWriter::new(file);
                if let Err(e) = zip_add_dir(&mut zip, &path, &name) {
                    let _ = fs::remove_file(&out);
                    return Err(e);
                }
                zip.finish()?;
                Ok(out)
            })();
            match result {
                Ok(out) => {
                    let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                    state.add_item("to_phone", "file", format!("{name}.zip"), size, Some(out));
                }
                Err(e) => show_error(&format!("Impossible de compresser « {name} » : {e}")),
            }
        } else if let Ok(meta) = fs::metadata(&path) {
            state.add_item("to_phone", "file", name, meta.len(), Some(path));
        }
    }
}

/// Dossier « data » à côté de l'application si le marqueur portable.txt est présent et inscriptible.
fn portable_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    if cfg!(target_os = "macos") && dir.ends_with("Contents/MacOS") {
        dir = dir.ancestors().nth(3)?.to_path_buf(); // dossier qui contient le .app
    }
    if !dir.join("portable.txt").is_file() {
        return None;
    }
    let data = dir.join("data");
    fs::create_dir_all(&data).ok()?;
    let probe = data.join(".ecriture");
    fs::write(&probe, b"ok").ok()?;
    let _ = fs::remove_file(probe);
    Some(data)
}

/// Le presse-papiers reste ouvert : sous Linux, son contenu disparaît avec son propriétaire.
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn with_clipboard<T>(action: impl FnOnce(&mut arboard::Clipboard) -> Option<T>) -> Option<T> {
    let mut guard = CLIPBOARD.lock().unwrap();
    if guard.is_none() {
        *guard = arboard::Clipboard::new().ok();
    }
    guard.as_mut().and_then(action)
}

fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(out)
}

fn show_error(message: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Skript QuickDrop")
        .set_description(message)
        .show();
}

// ───────────────────────────── Sécurité ─────────────────────────────

/// La fenêtre desktop (127.0.0.1) est toujours autorisée ; le reste doit présenter le jeton.
/// Les en-têtes Host/Origin sont contrôlés pour bloquer les sites web tiers.
async fn guard(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    mut req: Request,
    next: Next,
) -> Response {
    // Bloc séparé : aucun emprunt de la requête ne doit survivre jusqu'à l'await
    let (local, has_token, in_query, cookie) = {
        let header_str = |h: header::HeaderName| req.headers().get(h).and_then(|v| v.to_str().ok()).map(str::to_string);
        let host = header_str(header::HOST).unwrap_or_default();
        let origin = header_str(header::ORIGIN);

        if req.method() != Method::GET && origin.is_some_and(|o| o != format!("http://{host}")) {
            return (StatusCode::FORBIDDEN, "Origine refusée").into_response();
        }

        let local = addr.ip().is_loopback() && host == format!("127.0.0.1:{PORT}");
        let wanted = format!("token={}", state.token);
        let in_query = req.uri().query().is_some_and(|q| q.split('&').any(|p| p == wanted));
        let cookie = format!("qd_token={}", state.token);
        let in_cookie = header_str(header::COOKIE).is_some_and(|c| c.split(';').any(|p| p.trim() == cookie));
        let has_token = in_query || in_cookie;
        (local, has_token, in_query, cookie)
    };

    if !local && state.settings().token && !has_token {
        return (StatusCode::UNAUTHORIZED, Html(DENIED_HTML)).into_response();
    }

    req.extensions_mut().insert(Client { local, has_token });
    let mut res = next.run(req).await;
    if in_query {
        if let Ok(v) = HeaderValue::from_str(&format!("{cookie}; Path=/; HttpOnly; SameSite=Strict")) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}

async fn local_only(Extension(client): Extension<Client>, req: Request, next: Next) -> Response {
    if client.local {
        next.run(req).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

// ───────────────────────────── État & SSE ─────────────────────────────

fn server_url(state: &AppState) -> String {
    let ip = local_ip().map(|ip| ip.to_string()).unwrap_or_else(|_| "127.0.0.1".into());
    if state.settings().token {
        format!("http://{ip}:{PORT}/?token={}", state.token)
    } else {
        format!("http://{ip}:{PORT}")
    }
}

fn snapshot(state: &AppState, local: bool) -> Value {
    let settings = state.settings();
    let (items, batches) = {
        let store = state.store.lock().unwrap();
        let items: Vec<SharedItem> = store
            .items
            .iter()
            .filter(|i| local || i.direction == "to_phone")
            .cloned()
            .collect();
        let batches: Vec<Value> = store
            .batches
            .iter()
            .map(|b| {
                if local {
                    let total: u64 = b.files.iter().map(|f| f.1).sum();
                    json!({
                        "id": b.id, "approved": b.approved, "sender": b.sender, "total_size": format_bytes(total),
                        "files": b.files.iter().map(|(n, s)| json!({"name": n, "size": format_bytes(*s)})).collect::<Vec<_>>()
                    })
                } else {
                    json!({ "id": b.id, "approved": b.approved })
                }
            })
            .collect();
        (items, batches)
    };

    let mut data = json!({
        "version": VERSION,
        "pc_name": state.pc_name,
        "items": items,
        "batches": batches,
        "ui": {
            "profile": settings.profile, "anim": settings.anim, "blur": settings.blur, "opacity": settings.opacity,
            "grad_hover": settings.grad_hover, "theme": settings.theme, "accent": settings.accent, "corners": settings.corners
        }
    });

    if local {
        let url = server_url(state);
        let qr = QrCode::new(&url)
            .map(|c| {
                c.render::<svg::Color>()
                    .min_dimensions(200, 200)
                    .dark_color(svg::Color("#083344"))
                    .light_color(svg::Color("#ffffff"))
                    .build()
            })
            .unwrap_or_default();
        data["url"] = json!(url);
        data["account"] = json!(account::email(&state.config_dir));
        data["qr"] = json!(qr);
        data["folder"] = json!(state.download_dir().to_string_lossy());
        data["config_dir"] = json!(state.config_dir.to_string_lossy());
        data["settings"] = json!(settings);
        data["os"] = json!(std::env::consts::OS);
        data["portable"] = json!(state.portable);
    }
    data
}

async fn events(State(state): State<Shared>, Extension(client): Extension<Client>) -> impl IntoResponse {
    let rx = state.events.subscribe();
    let stream = futures_util::stream::unfold((state, rx, true), move |(state, mut rx, first)| async move {
        if !first {
            if let Err(broadcast::error::RecvError::Closed) = rx.recv().await {
                return None;
            }
        }
        // Coupe les clients restés connectés après activation du jeton
        if !client.local && !client.has_token && state.settings().token {
            return None;
        }
        let data = snapshot(&state, client.local).to_string();
        Some((Ok::<_, Infallible>(SseEvent::default().data(data)), (state, rx, false)))
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

// ───────────────────────────── Routes communes ─────────────────────────────

async fn root_page() -> Html<String> {
    Html(MOBILE_HTML.replace("/*CSS*/", CSS).replace("/*JS*/", COMMON_JS))
}

#[derive(Deserialize)]
struct RequestUpload {
    sender: String,
    files: Vec<(String, u64)>,
}

async fn request_upload(State(state): State<Shared>, Json(req): Json<RequestUpload>) -> Response {
    let total = req.files.iter().fold(0u64, |a, f| a.saturating_add(f.1));
    if req.files.is_empty() || total > MAX_UPLOAD {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Limite de 10 Go par envoi").into_response();
    }
    let confirm = state.settings().confirm;
    let id = {
        let mut store = state.store.lock().unwrap();
        store
            .batches
            .retain(|b| b.uploading || b.created.elapsed() < Duration::from_secs(600));
        if store.batches.len() >= 20 {
            return (StatusCode::TOO_MANY_REQUESTS, "Trop de demandes en attente").into_response();
        }
        let id = store.next_id();
        store.batches.push(Batch {
            id,
            sender: req.sender.chars().take(60).collect(),
            files: req.files,
            approved: if confirm { None } else { Some(true) },
            uploading: false,
            created: Instant::now(),
        });
        id
    };
    state.changed();
    Json(json!({ "id": id, "approved": !confirm })).into_response()
}

#[derive(Deserialize)]
struct BatchQuery {
    batch: usize,
}

/// Supprime le fichier partiel si le transfert échoue ou est interrompu.
struct PartialFile(Option<PathBuf>);
impl Drop for PartialFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// Retire la demande une fois l'envoi terminé, même en cas de coupure.
struct BatchGuard(Shared, usize);
impl Drop for BatchGuard {
    fn drop(&mut self) {
        self.0.store.lock().unwrap().batches.retain(|b| b.id != self.1);
        self.0.changed();
    }
}

async fn receive(state: &Shared, multipart: &mut Multipart, mut count: usize, mut remaining: u64) -> Result<(), String> {
    while let Some(mut field) = multipart.next_field().await.map_err(|e| e.to_string())? {
        let Some(raw) = field.file_name().map(str::to_string) else { continue };
        if count == 0 {
            return Err("Plus de fichiers que prévu".into());
        }
        count -= 1;
        let name = sanitize_name(&raw);
        let (file, path) = create_unique(&state.download_dir(), &name).map_err(|e| e.to_string())?;
        let mut partial = PartialFile(Some(path.clone()));
        let mut file = File::from_std(file);
        let mut written = 0u64;
        while let Some(chunk) = field.chunk().await.map_err(|e| e.to_string())? {
            let len = chunk.len() as u64;
            remaining = remaining.checked_sub(len).ok_or("Taille supérieure à celle annoncée")?;
            written += len;
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        file.flush().await.map_err(|e| e.to_string())?;
        partial.0 = None;
        let saved = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        state.add_item("to_pc", "file", saved, written, Some(path));
    }
    Ok(())
}

async fn upload_file(State(state): State<Shared>, Query(q): Query<BatchQuery>, mut multipart: Multipart) -> Response {
    let claimed = {
        let mut store = state.store.lock().unwrap();
        store
            .batches
            .iter_mut()
            .find(|b| b.id == q.batch && b.approved == Some(true) && !b.uploading)
            .map(|b| {
                b.uploading = true;
                (b.files.len(), b.files.iter().map(|f| f.1).sum::<u64>())
            })
    };
    let Some((count, total)) = claimed else {
        return (StatusCode::FORBIDDEN, "Transfert non approuvé par le PC").into_response();
    };
    let _guard = BatchGuard(state.clone(), q.batch);
    match receive(&state, &mut multipart, count, total).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

#[derive(Deserialize)]
struct TextPayload {
    text: String,
}

async fn upload_text(
    State(state): State<Shared>,
    Extension(client): Extension<Client>,
    Json(payload): Json<TextPayload>,
) -> Response {
    let text = payload.text.trim().to_string();
    if text.chars().count() > MAX_TEXT {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Message limité à 5 000 caractères").into_response();
    }
    if !text.is_empty() {
        let direction = if client.local { "to_phone" } else { "to_pc" };
        if !client.local && state.settings().auto_copy {
            let copy = text.clone();
            tokio::task::spawn_blocking(move || with_clipboard(|c| c.set_text(copy).ok()));
        }
        let size = text.len() as u64;
        state.add_item(direction, "text", text, size, None);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn file_response(path: &Path, name: &str) -> Response {
    let Ok(file) = File::open(path).await else {
        return (StatusCode::NOT_FOUND, "Fichier introuvable").into_response();
    };
    let len = file.metadata().await.map(|m| m.len()).ok();
    let ascii: String = name
        .chars()
        .map(|c| if (c.is_ascii_graphic() && c != '"' && c != '\\') || c == ' ' { c } else { '_' })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"; filename*=UTF-8''{}", ascii, encoded),
        );
    if let Some(len) = len {
        builder = builder.header(header::CONTENT_LENGTH, len);
    }
    builder
        .body(Body::from_stream(ReaderStream::new(file)))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn download_pc_file(State(state): State<Shared>, UrlPath(id): UrlPath<usize>) -> Response {
    let target = state
        .store
        .lock()
        .unwrap()
        .items
        .iter()
        .find(|it| it.id == id && it.direction == "to_phone")
        .and_then(|it| it.file_path.clone().map(|p| (p, it.name.clone())));
    match target {
        Some((path, name)) => file_response(&path, &name).await,
        None => (StatusCode::NOT_FOUND, "Fichier introuvable").into_response(),
    }
}

async fn download_all(State(state): State<Shared>) -> Response {
    let files: Vec<(PathBuf, String)> = state
        .store
        .lock()
        .unwrap()
        .items
        .iter()
        .filter(|i| i.direction == "to_phone")
        .filter_map(|i| i.file_path.clone().map(|p| (p, i.name.clone())))
        .collect();
    let temp = state.temp_dir.clone();
    let built = tokio::task::spawn_blocking(move || -> io::Result<PathBuf> {
        let (file, out) = create_unique(&temp, "tout.zip")?;
        let mut zip = zip::ZipWriter::new(file);
        let mut used = HashSet::new();
        for (path, name) in files {
            if !path.is_file() {
                continue;
            }
            let unique = (1..)
                .map(|n| numbered_name(&name, n))
                .find(|c| used.insert(c.to_lowercase()))
                .unwrap_or_else(|| name.clone());
            zip_add_file(&mut zip, unique, &path)?;
        }
        zip.finish()?;
        Ok(out)
    })
    .await;
    match built {
        Ok(Ok(path)) => {
            let response = file_response(&path, "Skript QuickDrop.zip").await;
            let _ = fs::remove_file(path); // Windows attend la fin de la lecture
            response
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "Compression impossible").into_response(),
    }
}

// ───────────────────────────── Routes desktop ─────────────────────────────

async fn desktop_page() -> Html<String> {
    Html(DESKTOP_HTML.replace("/*CSS*/", CSS).replace("/*JS*/", COMMON_JS))
}

async fn changelog() -> &'static str {
    include_str!("../CHANGELOG.md")
}

#[derive(Deserialize)]
struct Approve {
    id: usize,
    accept: bool,
}

async fn approve(State(state): State<Shared>, Json(a): Json<Approve>) -> impl IntoResponse {
    if let Some(b) = state.store.lock().unwrap().batches.iter_mut().find(|b| b.id == a.id) {
        b.approved = Some(a.accept);
        b.created = Instant::now();
    }
    state.changed();
    StatusCode::NO_CONTENT
}

async fn open_folder(State(state): State<Shared>) -> impl IntoResponse {
    let dir = state.download_dir();
    open_in_explorer(&dir);
    StatusCode::NO_CONTENT
}

fn open_in_explorer(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let _ = open::that_detached(dir);
}

#[derive(Deserialize)]
struct OpenLink {
    target: String,
}

/// Seules deux destinations sont permises : aucune adresse arbitraire n'est ouverte.
async fn open_link(State(state): State<Shared>, Json(link): Json<OpenLink>) -> impl IntoResponse {
    let url = match link.target.as_str() {
        "server" => server_url(&state),
        "bug" => BUG_URL.to_string(),
        "download" => DOWNLOAD_URL.to_string(),
        "connect" => "https://skript-apps.vercel.app/connecter?app=skript-quickdrop".to_string(),
        _ => return StatusCode::BAD_REQUEST,
    };
    match open::that_detached(url) {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Repli pour Ctrl+V / ⌘V quand la WebView ne transmet pas l'image.
async fn paste_clipboard(State(state): State<Shared>) -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(move || {
        let (png, size) = with_clipboard(|c| {
            let img = c.get_image().ok()?;
            let png = encode_png(&img.bytes, img.width as u32, img.height as u32)?;
            let size = png.len() as u64;
            Some((png, size))
        })?;
        let name = format!("capture-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"));
        let (mut file, path) = create_unique(&state.temp_dir, &name).ok()?;
        io::Write::write_all(&mut file, &png).ok()?;
        state.add_item("to_phone", "file", name, size, Some(path));
        Some(())
    })
    .await;
    StatusCode::NO_CONTENT
}

/// Réaffiche la fenêtre quand l'application est lancée une seconde fois.
async fn show_app() -> impl IntoResponse {
    if let Some(proxy) = UI.lock().unwrap().as_ref() {
        let _ = proxy.send_event(UserEvent::ShowWindow);
    }
    StatusCode::NO_CONTENT
}

fn wake_running_instance() -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", PORT)) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let request = format!("POST /api/show HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let mut reply = [0u8; 12];
    stream.write_all(request.as_bytes()).is_ok() && stream.read_exact(&mut reply).is_ok() && &reply == b"HTTP/1.1 204"
}

async fn pick_files(State(state): State<Shared>) -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(paths) = rfd::FileDialog::new().pick_files() {
            share_paths(&state, paths);
        }
    })
    .await;
    StatusCode::NO_CONTENT
}

async fn pick_folder(State(state): State<Shared>) -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            share_paths(&state, vec![path]);
        }
    })
    .await;
    StatusCode::NO_CONTENT
}

/// Image collée (Ctrl+V) dans la fenêtre desktop.
async fn paste_file(State(state): State<Shared>, mut multipart: Multipart) -> Response {
    while let Ok(Some(field)) = multipart.next_field().await {
        let raw = field.file_name().unwrap_or("image.png").to_string();
        let ext = raw.rsplit_once('.').map(|(_, e)| sanitize_name(e)).unwrap_or_else(|| "png".into());
        let Ok(bytes) = field.bytes().await else { continue };
        let name = format!("capture-{}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
        let Ok((file, path)) = create_unique(&state.temp_dir, &name) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let mut file = File::from_std(file);
        if file.write_all(&bytes).await.is_err() || file.flush().await.is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        state.add_item("to_phone", "file", name, bytes.len() as u64, Some(path));
    }
    StatusCode::NO_CONTENT.into_response()
}

fn save_or_500(state: &AppState, settings: Settings) -> Response {
    match state.save_settings(settings) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn set_settings(State(state): State<Shared>, Json(mut new): Json<Settings>) -> Response {
    new.download_dir = state.settings().download_dir; // modifié uniquement via le sélecteur
    new.blur = new.blur.min(32);
    new.opacity = new.opacity.clamp(50, 100);
    save_or_500(&state, new)
}

async fn choose_dir(State(state): State<Shared>) -> Response {
    let picked = tokio::task::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
        .await
        .unwrap_or(None);
    let Some(dir) = picked else { return StatusCode::NO_CONTENT.into_response() };
    let mut settings = state.settings();
    settings.download_dir = Some(dir.to_string_lossy().into_owned());
    save_or_500(&state, settings)
}

async fn reset_dir(State(state): State<Shared>) -> Response {
    let mut settings = state.settings();
    settings.download_dir = None;
    save_or_500(&state, settings)
}

async fn clear_items(State(state): State<Shared>) -> impl IntoResponse {
    state.store.lock().unwrap().items.clear();
    state.changed();
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

async fn login(State(state): State<Shared>, Json(c): Json<Code>) -> Response {
    match account::login(&state.config_dir, c.code.trim()).await {
        Ok(()) => {
            state.changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

async fn logout(State(state): State<Shared>) -> impl IntoResponse {
    account::logout(&state.config_dir);
    state.changed();
    StatusCode::NO_CONTENT
}

async fn read_warnings(State(state): State<Shared>) -> Response {
    match account::warnings(&state.config_dir, None).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, e).into_response(),
    }
}

async fn write_warning(State(state): State<Shared>, Json(change): Json<serde_json::Value>) -> Response {
    match account::warnings(&state.config_dir, Some(change)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

fn router(state: Shared) -> Router {
    let desktop = Router::new()
        .route("/desktop", get(desktop_page))
        .route("/api/changelog", get(changelog))
        .route("/api/approve", post(approve))
        .route("/api/open-folder", post(open_folder))
        .route("/api/pick-files", post(pick_files))
        .route("/api/pick-folder", post(pick_folder))
        .route("/api/paste", post(paste_file))
        .route("/api/settings", post(set_settings))
        .route("/api/choose-dir", post(choose_dir))
        .route("/api/reset-dir", post(reset_dir))
        .route("/api/clear", post(clear_items))
        .route("/api/open-link", post(open_link))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/warnings", get(read_warnings).post(write_warning))
        .route("/api/paste-clipboard", post(paste_clipboard))
        .route("/api/show", post(show_app))
        .merge(radar::desktop_routes())
        .route_layer(middleware::from_fn(local_only));

    Router::new()
        .route("/", get(root_page).post(upload_file))
        .route("/api/events", get(events))
        .route("/api/text", post(upload_text))
        .route("/api/request-upload", post(request_upload))
        .route("/download/:id", get(download_pc_file))
        .route("/download-all", get(download_all))
        .merge(desktop)
        .merge(radar::routes())
        // marge de 10 Mo pour l'enveloppe multipart
        .layer(DefaultBodyLimit::max((MAX_UPLOAD + 10 * 1024 * 1024) as usize))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

// ───────────────────────────── Application ─────────────────────────────

enum UserEvent {
    Drag(bool),
    Menu(String),
    ShowWindow,
}

static UI: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

/// Sous macOS, sans menu « Édition », ⌘C / ⌘V / ⌘A ne fonctionnent pas dans la WebView.
#[cfg(target_os = "macos")]
fn mac_menu() -> Menu {
    use tray_icon::menu::{accelerator::{Accelerator, Code, Modifiers}, PredefinedMenuItem as P, Submenu};
    let menu = Menu::new();
    let quit = MenuItem::with_id("quit", "Quitter Skript QuickDrop", true, Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyQ)));
    let app = Submenu::new("Skript QuickDrop", true);
    let _ = app.append_items(&[&quit]);
    let edit = Submenu::new("Édition", true);
    let _ = edit.append_items(&[&P::undo(None), &P::redo(None), &P::separator(), &P::cut(None), &P::copy(None), &P::paste(None), &P::select_all(None)]);
    let window = Submenu::new("Fenêtre", true);
    let _ = window.append_items(&[&P::minimize(None), &P::close_window(None)]);
    let _ = menu.append_items(&[&app, &edit, &window]);
    menu.init_for_nsapp();
    menu
}

fn create_tray() -> Option<tray_icon::TrayIcon> {
    // Sous Linux, l'absence de libayatana-appindicator provoque une panique : on continue sans icône
    std::panic::catch_unwind(|| {
        let menu = Menu::new();
        let _ = menu.append_items(&[
            &MenuItem::with_id("open", "Ouvrir Skript QuickDrop", true, None),
            &MenuItem::with_id("folder", "Ouvrir le dossier", true, None),
            &MenuItem::with_id("quit", "Quitter", true, None),
        ]);
        let icon = tray_icon::Icon::from_rgba(icon::icon_rgba(64), 64, 64).ok()?;
        TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(cfg!(not(windows)))
            .with_tooltip("Skript QuickDrop")
            .with_icon(icon)
            .build()
            .ok()
    })
    .ok()
    .flatten()
}

fn start_mdns() -> Option<ServiceDaemon> {
    let ip = local_ip().ok()?.to_string();
    let daemon = ServiceDaemon::new().ok()?;
    let info = ServiceInfo::new(
        "_http._tcp.local.",
        "Skript QuickDrop",
        "skript-quickdrop.local.",
        ip.as_str(),
        PORT,
        &[("path", "/")][..],
    )
    .ok()?;
    daemon.register(info).ok()?;
    Some(daemon)
}

fn drag_handler(
    state: Shared,
    proxy: EventLoopProxy<UserEvent>,
    runtime: tokio::runtime::Handle,
) -> impl Fn(DragDropEvent) -> bool + 'static {
    move |event| {
        match event {
            DragDropEvent::Enter { paths, .. } if !paths.is_empty() => {
                let _ = proxy.send_event(UserEvent::Drag(true));
            }
            DragDropEvent::Leave => {
                let _ = proxy.send_event(UserEvent::Drag(false));
            }
            DragDropEvent::Drop { paths, .. } => {
                let _ = proxy.send_event(UserEvent::Drag(false));
                let state = state.clone();
                runtime.spawn_blocking(move || share_paths(&state, paths));
            }
            _ => {}
        }
        true // empêche la WebView d'ouvrir le fichier déposé
    }
}

/// Windows distingue l'icône de la fenêtre de celle de la barre des tâches : on définit les deux.
trait TaskbarIcon {
    fn with_taskbar_icon_compat(self) -> Self;
}
impl TaskbarIcon for WindowBuilder {
    #[cfg(windows)]
    fn with_taskbar_icon_compat(self) -> Self {
        use tao::platform::windows::WindowBuilderExtWindows;
        self.with_taskbar_icon(Icon::from_rgba(icon::icon_rgba(256), 256, 256).ok())
    }
    #[cfg(not(windows))]
    fn with_taskbar_icon_compat(self) -> Self {
        self
    }
}

fn main() {
    // Utilisé par la compilation pour générer les icônes macOS et Linux
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, path, size] = args.as_slice() {
        if flag == "--export-icon" {
            let size: u32 = size.parse().expect("taille invalide");
            let png = encode_png(&icon::icon_rgba(size), size, size).expect("encodage PNG");
            fs::write(path, png).expect("écriture de l'icône");
            return;
        }
    }

    let portable = portable_data_dir();
    let config_dir = portable.clone().unwrap_or_else(|| {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Skript QuickDrop")
    });
    let settings: Settings = fs::read(config_dir.join("settings.json"))
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    let temp_dir = portable
        .clone()
        .unwrap_or_else(|| dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("Skript QuickDrop"))
        .join("tmp");

    let listener = match std::net::TcpListener::bind(("0.0.0.0", PORT)) {
        Ok(l) => l,
        Err(e) => {
            if wake_running_instance() {
                return;
            }
            show_error(&format!(
                "Le port {PORT} est indisponible. L'application est peut-être déjà ouverte (voir la barre des tâches).\n\n{e}"
            ));
            return;
        }
    };
    let _ = fs::remove_dir_all(&temp_dir); // restes de la session précédente

    let state: Shared = Arc::new(AppState {
        store: Mutex::new(Store::default()),
        settings: Mutex::new(settings),
        events: broadcast::channel(32).0,
        token: rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(24)
            .map(char::from)
            .collect(),
        pc_name: gethostname::gethostname().to_string_lossy().into_owned(),
        portable: portable.is_some(),
        config_dir,
        temp_dir,
    });
    let _ = fs::create_dir_all(state.download_dir());

    let runtime = tokio::runtime::Runtime::new().expect("démarrage de tokio");
    listener.set_nonblocking(true).expect("socket non bloquante");
    let app = router(state.clone());
    runtime.spawn(async move {
        let listener = tokio::net::TcpListener::from_std(listener).expect("écoute réseau");
        let service = app.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(e) = axum::serve(listener, service).await {
            show_error(&format!("Le serveur local s'est arrêté : {e}"));
        }
    });
    let mdns = start_mdns();
    let account_state = state.clone();
    runtime.spawn(async move {
        account::refresh(&account_state.config_dir).await;
        account_state.changed();
    });

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    *UI.lock().unwrap() = Some(proxy.clone());

    // Ramène la fenêtre au premier plan quand une demande attend une réponse (même réduite)
    let (watched, alert_proxy, mut rx) = (state.clone(), proxy.clone(), state.events.subscribe());
    runtime.spawn(async move {
        let mut last = 0;
        while !matches!(rx.recv().await, Err(broadcast::error::RecvError::Closed)) {
            let pending = watched
                .store
                .lock()
                .unwrap()
                .batches
                .iter()
                .filter(|b| b.approved.is_none())
                .map(|b| b.id)
                .max();
            if let Some(id) = pending.filter(|&id| id > last) {
                last = id;
                let _ = alert_proxy.send_event(UserEvent::ShowWindow);
            }
        }
    });

    let rgba = icon::icon_rgba(64);
    let window = WindowBuilder::new()
        .with_title(format!("Skript QuickDrop v{VERSION}"))
        .with_window_icon(Icon::from_rgba(rgba.clone(), 64, 64).ok())
        .with_taskbar_icon_compat()
        .with_inner_size(tao::dpi::LogicalSize::new(640.0, 820.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(440.0, 640.0))
        .build(&event_loop)
        .expect("création de la fenêtre");

    // Données WebView2 dans AppData : l'exe peut vivre dans un dossier protégé
    let web_data = portable
        .map(|d| d.join("webview"))
        .or_else(|| dirs::data_local_dir().map(|d| d.join("Skript QuickDrop")));
    let mut web_context = WebContext::new(web_data);
    let builder = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(format!("http://127.0.0.1:{PORT}/desktop"))
        .with_clipboard(true)
        .with_drag_drop_handler(drag_handler(state.clone(), proxy.clone(), runtime.handle().clone()));
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window);
    // Linux : intégration GTK (nécessaire sous Wayland)
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().expect("conteneur GTK"))
    };
    let webview = match webview {
        Ok(w) => w,
        Err(e) => {
            show_error(&format!("Impossible d'ouvrir l'interface (moteur web du système requis : WebView2 ou WebKitGTK) : {e}"));
            return;
        }
    };

    // Icône de la barre des tâches
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(e.id.0));
    }));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = e {
            let _ = proxy.send_event(UserEvent::ShowWindow);
        }
    }));
    // Créés au démarrage de la boucle d'événements (obligatoire sous macOS)
    let mut tray = None;
    #[cfg(target_os = "macos")]
    let mut app_menu = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep = &runtime; // le serveur vit aussi longtemps que la fenêtre
        #[cfg(target_os = "macos")]
        let _ = &app_menu;
        let show = || {
            window.set_visible(true);
            window.set_minimized(false);
            window.set_focus();
        };
        let mut quit = false;
        match event {
            Event::NewEvents(StartCause::Init) => {
                tray = create_tray();
                #[cfg(target_os = "macos")]
                {
                    app_menu = Some(mac_menu());
                }
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => show(),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if state.settings().tray && tray.is_some() {
                    window.set_visible(false);
                } else {
                    quit = true;
                }
            }
            Event::UserEvent(UserEvent::Drag(on)) => {
                let _ = webview.evaluate_script(&format!("window.qdDrag && window.qdDrag({on})"));
            }
            Event::UserEvent(UserEvent::ShowWindow) => show(),
            Event::UserEvent(UserEvent::Menu(id)) => match id.as_str() {
                "open" => show(),
                "folder" => open_in_explorer(&state.download_dir()),
                "quit" => quit = true,
                _ => {}
            },
            _ => {}
        }
        if quit {
            tray = None; // retire l'icône immédiatement
            if let Some(daemon) = &mdns {
                let _ = daemon.shutdown();
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

// ───────────────────────────── Interface embarquée ─────────────────────────────

const DENIED_HTML: &str = r##"<!doctype html><html lang="fr"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Skript QuickDrop</title><body style="font:16px system-ui;background:#12131c;color:#e8eaf3;padding:30px;text-align:center">
<h2>🔒 Accès protégé</h2><p>Scanne à nouveau le QR Code affiché sur le PC.</p></body></html>"##;

// Variables, verre dépoli, hovers et changelog repris de Skript Draft.
const CSS: &str = r##"
:root{--accent:#0284c7;--accent-mid:#06b6d4;--accent-2:#10b981;--accent-soft:color-mix(in srgb,var(--accent) 13%,transparent);
--glass-a:72%;--glass-blur:16px;--r:18px;--r-ctl:10px;--anim-k:1;--ease:cubic-bezier(.22,.8,.28,1);
color-scheme:light;--bg:#eceef8;--panel-solid:#fff;--panel:color-mix(in srgb,var(--panel-solid) var(--glass-a),transparent);
--line:#e0e3ee;--line-strong:#cdd2e0;--text:#1f2430;--muted:#6b7280;--hover:color-mix(in srgb,var(--accent) 8%,#eef0f6);--soft:#f7f8fc;--shadow:0 8px 30px rgba(40,40,90,.10)}
html[data-mode=dark]{color-scheme:dark;--bg:#12131c;--panel-solid:#1c1e2b;--line:#2b2e40;--line-strong:#3a3e55;--text:#e8eaf3;--muted:#959bb2;--hover:#272a3c;--soft:#20233a;--shadow:0 8px 30px rgba(0,0,0,.45);--accent-soft:color-mix(in srgb,var(--accent) 24%,transparent)}
html[data-mode=amoled]{color-scheme:dark;--bg:#000;--panel-solid:#0b0b10;--line:#1d1d28;--line-strong:#2c2c3c;--text:#f0f1f7;--muted:#9096ad;--hover:#17171f;--soft:#101016;--shadow:0 8px 30px rgba(0,0,0,.8);--accent-soft:color-mix(in srgb,var(--accent) 26%,transparent)}
html[data-accent=violet]{--accent:#7c3aed;--accent-mid:#b344c6;--accent-2:#ec4899}
html[data-accent=blue]{--accent:#2f5bea;--accent-mid:#1b89df;--accent-2:#06b6d4}
html[data-accent=orange]{--accent:#ea580c;--accent-mid:#f07d0c;--accent-2:#f59e0b}
html[data-corners=square]{--r:0px;--r-ctl:0px}html[data-corners=round]{--r:26px;--r-ctl:18px}
html[data-anim=subtle]{--anim-k:.6}html[data-anim=lively]{--anim-k:1.5}
*{box-sizing:border-box}
body{margin:0;font:13.5px/1.45 'Inter','Segoe UI',system-ui,sans-serif;color:var(--text);min-height:100vh;
background:radial-gradient(1100px 700px at 12% 8%,color-mix(in srgb,var(--accent) 22%,transparent),transparent 60%),radial-gradient(900px 600px at 92% 92%,color-mix(in srgb,var(--accent-2) 20%,transparent),transparent 60%),var(--bg);background-attachment:fixed}
.card{background:var(--panel);border:1px solid var(--line);border-radius:var(--r);box-shadow:var(--shadow);backdrop-filter:blur(var(--glass-blur)) saturate(1.3)}
.btn,.seg,.set-tab,.url-pill,.ver-pill{font:600 12px 'Inter','Segoe UI',system-ui,sans-serif;color:var(--text);border:1px solid var(--line);background-color:var(--panel-solid);border-radius:var(--r-ctl);padding:7px 12px;cursor:pointer;text-decoration:none;display:inline-flex;align-items:center;justify-content:center;gap:6px;transition:transform calc(.16s*var(--anim-k)) var(--ease),box-shadow .2s,border-color .16s}
.btn:hover,.seg:not(.on):hover,.set-tab:not(.on):hover,.url-pill:hover,.ver-pill:hover,.item:hover{border-color:var(--line-strong);background-origin:border-box;background-image:linear-gradient(120deg,color-mix(in srgb,var(--accent) 16%,var(--hover)),color-mix(in srgb,var(--accent-2) 16%,var(--hover)),color-mix(in srgb,var(--accent) 16%,var(--hover)));background-size:200% 100%;animation:gradFlow 1.6s linear infinite}
.btn:active{transform:scale(.94)}html[data-anim=lively] .btn:hover{transform:translateY(-2px);box-shadow:0 4px 12px rgba(30,30,80,.15)}
.btn-primary,.btn-primary:hover,.seg.on,.set-tab.on{color:#fff;border-color:transparent;background-origin:border-box;background-image:linear-gradient(120deg,var(--accent),var(--accent-mid),var(--accent-2),var(--accent));background-size:200% 100%}
.btn-primary:hover{box-shadow:0 5px 16px color-mix(in srgb,var(--accent) 42%,transparent);animation:gradFlow 1.6s linear infinite}
.btn-danger:hover{color:#d93a3a;border-color:#d93a3a}
:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
@keyframes gradFlow{0%{background-position:0% 50%}100%{background-position:200% 50%}}
.brand-name{font-weight:800;font-size:17px;background:linear-gradient(120deg,var(--accent),var(--accent-2),var(--accent));background-size:200% 100%;-webkit-background-clip:text;background-clip:text;color:transparent;animation:gradFlow 2.6s linear infinite}
.logo svg{width:36px;height:36px;display:block}
.muted{color:var(--muted)}.spacer{flex:1}.row{display:flex;gap:8px;align-items:center;flex-wrap:wrap}
input,textarea{font:inherit;color:var(--text);background:var(--panel-solid);border:1px solid var(--line);border-radius:var(--r-ctl);padding:8px 11px;min-width:0}
input[type=range],input[type=checkbox]{padding:0;accent-color:var(--accent)}
.item{display:flex;align-items:center;gap:10px;padding:10px 12px;border-radius:var(--r-ctl);background-color:var(--panel-solid);border:1px solid var(--line);flex:none}
.item-info{flex:1;min-width:0}.item-name{font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.badge{padding:1px 8px;border-radius:99px;font-weight:700;font-size:10.5px;background:var(--accent-soft);color:var(--accent)}
.empty{margin:auto;text-align:center;color:var(--muted);padding:12px}
html[data-anim=off] *,html[data-anim=off] *::before,html[data-anim=off] *::after{animation:none!important;transition:none!important}
html[data-grad=off] :is(.btn,.seg,.set-tab,.url-pill,.ver-pill,.item,.cl-entry):hover{animation:none!important}
html[data-grad=off] :is(.btn:not(.btn-primary),.seg:not(.on),.set-tab:not(.on),.url-pill,.ver-pill,.item):hover{background-image:none}
html[data-flat] :is(.btn-primary,.seg.on,.set-tab.on){background-image:none!important;background-color:var(--accent)!important}
html[data-flat] body{background-image:none}
#toasts{position:fixed;right:12px;bottom:42px;z-index:60;display:flex;flex-direction:column;gap:8px;max-width:min(340px,90vw)}
.toast{font:600 13px system-ui;text-align:left;color:#fff;border:0;border-radius:var(--r-ctl);padding:11px 14px;background:#2563eb;box-shadow:var(--shadow);cursor:pointer;overflow-wrap:anywhere;animation:toastIn .28s var(--ease)}
.toast.success{background:#15803d}.toast.error{background:#c62828}.toast.warning{background:#b45309}
@keyframes toastIn{from{opacity:0;transform:translateX(30px)}}
"##;

const COMMON_JS: &str = r##"
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
function resolveUi(u) {
  const presets = { performance: ['off',0,100,false], balanced: ['subtle',12,82,true], graphics: ['normal',24,62,true] };
  let p = u.profile;
  if (p === 'auto') {
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) p = 'performance';
    else if ((navigator.hardwareConcurrency || 8) <= 4) p = 'balanced';
    else return { ...u, anim: 'normal', blur: 16, opacity: 72, grad_hover: true };
  }
  if (p === 'custom') return u;
  const [anim, blur, opacity, grad_hover] = presets[p];
  return { ...u, anim, blur, opacity, grad_hover };
}
function applyUi(u) {
  const r = resolveUi(u), h = document.documentElement;
  Object.assign(h.dataset, { mode: r.theme, accent: r.accent, corners: r.corners, anim: r.anim, grad: r.grad_hover ? 'on' : 'off' });
  h.toggleAttribute('data-flat', u.profile === 'performance');
  h.style.setProperty('--glass-blur', r.blur + 'px');
  h.style.setProperty('--glass-a', r.opacity + '%');
}
async function copyText(t) {
  try { await navigator.clipboard.writeText(t); return; } catch (_) {}
  const a = document.createElement('textarea'); a.value = t; document.body.append(a); a.select(); document.execCommand('copy'); a.remove();
}
function flash(button, label) {
  const old = button.textContent; if (old === label) return;
  button.textContent = label; setTimeout(() => button.textContent = old, 1200);
}
const post = async (url, body) => {
  try {
    const res = await fetch(url, { method: 'POST', headers: body ? { 'Content-Type': 'application/json' } : {}, body: body && JSON.stringify(body) });
    if (!res.ok) toast((await res.text()) || 'Action impossible', 'error');
    return res;
  } catch (e) { toast('Connexion impossible', 'error'); throw e; }
};
function toast(message, type = 'info', onClick) {
  let box = $('toasts');
  if (!box) { box = document.createElement('div'); box.id = 'toasts'; box.setAttribute('aria-live', 'polite'); document.body.append(box); }
  const t = document.createElement('button');
  t.className = 'toast ' + type;
  t.textContent = message;
  t.onclick = () => { t.remove(); onClick && onClick(); };
  box.append(t);
  setTimeout(() => t.remove(), onClick ? 15000 : 4500);
}
const newer = (a, b) => a.replace(/^v/i, '').localeCompare(b.replace(/^v/i, ''), undefined, { numeric: true }) > 0;
async function checkUpdate(current) {
  try {
    const { version } = await (await fetch('https://skript-apps.vercel.app/api/version/skript-quickdrop')).json();
    if (version && newer(version, current)) toast(`Version ${version} disponible : cliquer pour la télécharger`, 'warning', () => post('/api/open-link', { target: 'download' }));
  } catch (_) { /* hors ligne : on réessaiera au prochain lancement */ }
}
// Notifications tirées du flux temps réel (PC et mobile)
window.EventSource = class extends EventSource {
  constructor(url) {
    super(url);
    const desktop = location.pathname === '/desktop';
    let last = null, lost = false;
    this.addEventListener('message', e => {
      const d = JSON.parse(e.data), max = Math.max(last ?? 0, ...d.items.map(i => i.id));
      if (last === null) { if (desktop) checkUpdate(d.version); }
      else d.items.filter(i => i.id > last && i.direction === (desktop ? 'to_pc' : 'to_phone'))
        .forEach(i => toast(i.kind === 'text' ? 'Nouveau message reçu' : `« ${i.name} » reçu (${i.size_str})`, 'success'));
      last = max;
    });
    this.addEventListener('error', () => { if (!lost) toast('Connexion perdue, nouvelle tentative…', 'warning'); lost = true; });
    this.addEventListener('open', () => { if (lost) toast('Connexion rétablie', 'success'); lost = false; });
  }
};
"##;

const DESKTOP_HTML: &str = r##"<!doctype html>
<html lang="fr"><head><meta charset="UTF-8"><title>Skript QuickDrop</title>
<style>/*CSS*/
body{height:100vh;overflow:hidden;display:flex;flex-direction:column;gap:11px;padding:14px 14px 42px}
header{display:flex;align-items:center;gap:10px;padding:10px 14px;flex-wrap:wrap}
.dot{display:inline-block;width:8px;height:8px;border-radius:50%;background:#16a34a;margin-right:5px}
.hero{display:flex;gap:16px;padding:14px;align-items:center}
#qr{background:#fff;padding:8px;border-radius:var(--r-ctl);flex:none}#qr svg{display:block;width:136px;height:136px}
.url-pill{min-width:0;word-break:break-all;text-align:left;text-decoration:underline}
.send{padding:11px 12px}.send input[type=text]{flex:1}
.feed{flex:1;min-height:110px;display:flex;flex-direction:column;padding:12px 14px}
#list{flex:1;overflow-y:auto;display:flex;flex-direction:column;gap:8px;margin-top:8px}
footer{position:fixed;left:0;right:0;bottom:0;height:32px;display:flex;align-items:center;justify-content:space-between;gap:10px;padding:0 12px;background:var(--panel);border-top:1px solid var(--line);font-size:11px;backdrop-filter:blur(var(--glass-blur))}
#folder{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.ver-pill{padding:1px 9px;font-size:11px;border-radius:99px}
.overlay{position:fixed;inset:0;z-index:20;display:none;place-items:center;padding:18px;background:rgba(10,12,30,.45);backdrop-filter:blur(6px)}
.overlay.show{display:grid}
.modal{width:min(560px,100%);max-height:88vh;display:flex;flex-direction:column;padding:18px;background:var(--panel-solid);animation:modalIn calc(.26s*var(--anim-k)) var(--ease)}
.modal h3{margin:0 0 10px;font-size:16px;display:flex;justify-content:space-between;align-items:center}
.modal-body{overflow-y:auto;min-height:0}
@keyframes modalIn{from{opacity:0;transform:translateY(12px) scale(.97)}}
#splash{position:fixed;inset:0;z-index:50;display:grid;place-items:center;background:var(--bg);transition:opacity .35s,visibility .35s}
#splash.out{opacity:0;visibility:hidden}#splash .card{padding:30px;text-align:center;width:min(340px,86vw);animation:modalIn .45s var(--ease)}
#splash svg{width:92px;height:92px;animation:float 3.2s ease-in-out infinite}@keyframes float{50%{transform:translateY(-7px)}}
.bar{height:7px;border-radius:99px;margin-top:14px;background:linear-gradient(120deg,var(--accent),var(--accent-2),var(--accent));background-size:200% 100%;animation:gradFlow 1s linear infinite}
#drop{position:fixed;inset:14px;z-index:40;display:none;place-items:center;text-align:center;font-weight:700;font-size:20px;color:var(--accent);background:color-mix(in srgb,var(--panel-solid) 82%,transparent);backdrop-filter:blur(6px);border-radius:24px;pointer-events:none}
#drop.show{display:grid}#drop svg{position:absolute;inset:0;width:100%;height:100%}
#drop rect{width:calc(100% - 4px);height:calc(100% - 4px);fill:none;stroke:var(--accent);stroke-width:4;stroke-dasharray:14 10;animation:march .6s linear infinite}@keyframes march{to{stroke-dashoffset:-24}}
.set{display:grid;grid-template-columns:170px 1fr;gap:14px;min-height:380px}
.set nav{display:flex;flex-direction:column;gap:6px}.set-tab{justify-content:flex-start}
.field{margin-bottom:14px}.field>b{display:block;margin-bottom:6px}.field input[type=range]{width:100%}
.seg-group{display:flex;gap:4px;flex-wrap:wrap}
.chk{display:flex;gap:9px;align-items:center;padding:10px 12px;border:1px solid var(--line);border-radius:var(--r-ctl);background:var(--soft);margin-bottom:8px;cursor:pointer}
fieldset{border:0;padding:0;margin:0}fieldset:disabled{opacity:.45}
.path{word-break:break-all;padding:8px 10px;border-radius:var(--r-ctl);background:var(--soft);border:1px solid var(--line);margin-bottom:8px;font-size:12px}
.sw{width:30px;height:30px;border-radius:50%;border:0;cursor:pointer;transition:transform .16s}.sw:hover{transform:scale(1.14)}
.sw.on{box-shadow:0 0 0 2px var(--panel-solid),0 0 0 4.5px var(--accent)}
.cl-entry{padding:12px 15px;margin:2px 4px 10px;border:1px solid var(--line);border-radius:var(--r-ctl);background:var(--soft);transition:transform .16s var(--ease),box-shadow .16s}
.cl-entry:not(.current):hover{transform:translateY(-2px);border-color:color-mix(in srgb,var(--accent) 42%,var(--line));box-shadow:0 8px 22px rgba(20,25,50,.08),inset 3px 0 0 var(--accent)}
.cl-entry.current{border:2px solid #16a34a;border-left-width:4px;background:color-mix(in srgb,#16a34a 9%,var(--soft))}
.cl-entry.current:hover{transform:translateY(-2px);border-color:transparent;background:linear-gradient(120deg,color-mix(in srgb,var(--accent) 14%,var(--panel-solid)),color-mix(in srgb,var(--accent-2) 14%,var(--panel-solid)),color-mix(in srgb,var(--accent) 14%,var(--panel-solid))) padding-box,linear-gradient(120deg,var(--accent),var(--accent-2),var(--accent)) border-box;background-size:200% 100%;animation:gradFlow 2s linear infinite}
.current-ver{background:color-mix(in srgb,#16a34a 18%,transparent);color:#16a34a}
.cl-sec{--c:#16a34a;margin-top:8px;padding:8px 12px;border-radius:var(--r-ctl);border:1px solid color-mix(in srgb,var(--c) 32%,var(--line));background:color-mix(in srgb,var(--c) 7%,transparent)}
.cl-sec.changed{--c:#2563eb}.cl-sec.fixed{--c:#ea580c}
.cl-head{width:100%;display:flex;gap:7px;align-items:center;border:0;background:none;padding:0;cursor:pointer;font-family:inherit;font-size:12.5px;font-weight:700;color:var(--c)}
.cl-count{margin-left:auto;min-width:22px;border-radius:99px;background:color-mix(in srgb,var(--c) 18%,transparent);font-size:11px}
.cl-content{display:grid;grid-template-rows:0fr;transition:grid-template-rows .26s var(--ease)}.expanded .cl-content{grid-template-rows:1fr}
.cl-content ul{min-height:0;overflow:hidden;margin:0;padding-left:18px}.cl-content li{margin-top:5px}
@media(max-width:520px){.set{grid-template-columns:1fr}.hero{flex-direction:column;text-align:center}}
</style></head><body>

<div id="splash"><div class="card"><span class="splash-logo"></span><div class="brand-name">Skript QuickDrop</div><div class="muted">Transfert local ultra-rapide, v1.2.0</div><div class="bar"></div></div></div>
<div id="drop"><svg><rect x="2" y="2" rx="22"/></svg><span>Dépose ici pour envoyer au téléphone<br><small>Les dossiers sont compressés en .zip</small></span></div>

<header class="card">
  <span class="logo"></span>
  <div><div class="brand-name">Skript QuickDrop</div><div class="muted"><span class="dot"></span><span id="pcName">Connexion…</span></div></div>
  <div class="spacer"></div>
  <button class="btn" onclick="post('/api/open-folder')">📂 Dossier</button>
  <a class="btn" href="/radar">📡 Radar</a>
  <button class="btn" id="adminBtn" hidden onclick="$('admin').classList.add('show')">🛡️ Admin</button>
  <button class="btn" id="accountBtn" onclick="$('account').classList.add('show')">👤 Compte</button>
  <button class="btn" onclick="openNews()">✨ Nouveautés</button>
  <button class="btn" onclick="openSettings()">⚙️ Paramètres</button>
  <button class="btn" onclick="post('/api/open-link', { target: 'bug' })">🐞 Signaler un bug</button>
</header>

<section class="card hero">
  <div id="qr"></div>
  <div><b style="font-size:15px">Connecte ton téléphone</b><div class="muted">Scanne ce QR Code avec l'appareil photo, sur le même réseau Wi-Fi. Adresse mDNS : skript-quickdrop.local:8420</div>
  <div class="row" style="margin-top:8px;flex-wrap:nowrap"><button class="url-pill" id="url" title="Ouvrir dans le navigateur"></button><button class="btn" id="copyUrl" style="flex:none">📋 Copier le lien</button></div></div>
</section>

<section class="card send">
  <div class="row">
    <button class="btn btn-primary" onclick="post('/api/pick-files')">📤 Envoyer des fichiers</button>
    <button class="btn" onclick="post('/api/pick-folder')">🗜️ Envoyer un dossier</button>
    <div class="spacer"></div>
    <label class="row" title="Copie les textes reçus du téléphone"><input type="checkbox" id="quickCopy" onchange="set('auto_copy',this.checked)">Auto-copie</label>
    <button class="btn btn-danger" onclick="post('/api/clear')">🗑️ Vider</button>
  </div>
  <div class="row" style="margin-top:8px;flex-wrap:nowrap">
    <input type="text" id="pcText" maxlength="5000" placeholder="Lien ou texte pour le téléphone (ou Ctrl+V d'une image)" onkeydown="if(event.key==='Enter')sendText()">
    <button class="btn btn-primary" onclick="sendText()">Envoyer</button>
  </div>
</section>

<section class="card feed"><div class="row"><b>Activité récente</b><div class="spacer"></div><span class="muted" id="count"></span></div><div id="list"></div></section>

<footer><button class="ver-pill" onclick="openNews()">v1.2.0</button><span class="muted" id="folder"></span></footer>

<div class="overlay" id="approve"><div class="card modal">
  <h3>🛡️ Demande de transfert entrant</h3>
  <div><b id="mSender"></b> souhaite t'envoyer <b id="mTotal"></b> :</div>
  <div class="modal-body path" id="mFiles" style="max-height:160px;margin-top:10px"></div>
  <div class="row" style="justify-content:flex-end"><button class="btn btn-danger" onclick="decide(false)">✕ Refuser</button><button class="btn btn-primary" onclick="decide(true)">✓ Accepter et recevoir</button></div>
</div></div>

<div id="warnings"></div>
<div class="overlay" id="admin"><div class="card modal">
  <h3>🛡️ Avertissements <button class="btn" onclick="$('admin').classList.remove('show')">✕</button></h3>
  <input type="text" id="wTitle" maxlength="120" placeholder="Titre"><textarea id="wDesc" maxlength="1000" rows="3" placeholder="Description"></textarea>
  <p><select id="wLevel"><option value="medium">Moyen</option><option value="high">Élevé</option><option value="special">Spécial</option></select> Fin : <input type="datetime-local" id="wEnd"></p>
  <button class="btn btn-primary" onclick="saveWarning()">Enregistrer</button><div id="wList"></div>
</div></div>

<div class="overlay" id="account"><div class="card modal">
  <h3>👤 Compte Skript <button class="btn" onclick="$('account').classList.remove('show')">✕</button></h3>
  <div id="accOut"><p>1. Ouvre le site et génère un code.</p>
    <button class="btn" onclick="post('/api/open-link', { target: 'connect' })">🌐 Obtenir un code</button>
    <p>2. Saisis-le ici.</p>
    <div class="row"><input type="text" id="code" inputmode="numeric" maxlength="6" placeholder="123456" onkeydown="if(event.key==='Enter')signIn()"><button class="btn btn-primary" onclick="signIn()">Se connecter</button></div>
  </div>
  <div id="accIn" hidden><p>Connecté : <b id="accEmail"></b></p><button class="btn btn-danger" onclick="post('/api/logout')">Se déconnecter</button></div>
</div></div>

<div class="overlay" id="news"><div class="card modal">
  <h3>✨ Nouveautés <button class="btn" onclick="closeAll()">✕</button></h3><div class="modal-body" id="newsBody"></div>
</div></div>

<div class="overlay" id="settings"><div class="card modal" style="width:min(720px,100%)">
  <h3>⚙️ Paramètres <button class="btn" onclick="closeAll()">✕</button></h3><div class="modal-body"><div class="set"><nav id="tabs"></nav><div id="pane"></div></div></div>
</div></div>

<script>/*JS*/
const LOGO = `<svg viewBox="0 0 512 512"><defs><linearGradient id="lg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#0284c7"/><stop offset=".5" stop-color="#06b6d4"/><stop offset="1" stop-color="#10b981"/></linearGradient></defs><rect x="24" y="24" width="464" height="464" rx="112" fill="url(#lg)"/><rect x="118" y="118" width="256" height="268" rx="34" fill="#fff"/><path d="M246 296V196M208 232l38-38 38 38" fill="none" stroke="#0284c7" stroke-width="22" stroke-linecap="round" stroke-linejoin="round"/><circle cx="338" cy="332" r="52" fill="#083344" stroke="#fff" stroke-width="6"/><polygon points="342,306 320,336 338,336 332,358 356,328 338,328" fill="#34d399"/></svg>`;
document.querySelectorAll('.logo,.splash-logo').forEach(e => e.innerHTML = LOGO);
let state = null, pendingId = null, tab = 0, listKey = '';

let editing = null;
const colors = { medium: '#b45309', high: '#c62828', special: '#6d28d9' };
function el(tag, text, onclick) { const e = document.createElement(tag); e.textContent = text; if (onclick) { e.onclick = onclick; e.className = 'btn'; } return e; }
async function loadWarnings() {
  try {
    const res = await fetch('/api/warnings'); if (!res.ok) return;
    const d = await res.json(), now = new Date();
    $('adminBtn').hidden = !d.admin;
    $('warnings').replaceChildren(...d.warnings.filter(w => new Date(w.starts_at) <= now && new Date(w.ends_at) > now).map(w => {
      const box = el('div', ''); box.style.cssText = `margin:8px;padding:10px 14px;border-radius:12px;color:#fff;background:${colors[w.level]}`;
      box.append(el('b', '⚠️ ' + w.title), el('div', w.description)); return box;
    }));
    $('wList').replaceChildren(...(d.admin ? d.warnings : []).map(w => {
      const row = el('p', w.title + ' ');
      row.append(el('button', 'Modifier', () => {
        editing = w.id; $('wTitle').value = w.title; $('wDesc').value = w.description; $('wLevel').value = w.level;
        const t = new Date(w.ends_at); $('wEnd').value = new Date(t - t.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
      }), el('button', 'Supprimer', async () => { if ((await post('/api/warnings', { delete: w.id })).ok) loadWarnings(); }));
      return row;
    }));
  } catch (_) { /* hors ligne */ }
}
async function saveWarning() {
  if ($('wTitle').value.trim().length < 2 || !$('wEnd').value) return toast('Titre et date de fin obligatoires', 'error');
  const res = await post('/api/warnings', { id: editing, title: $('wTitle').value.trim(), description: $('wDesc').value.trim(), level: $('wLevel').value, ends_at: new Date($('wEnd').value).toISOString() });
  if (res.ok) { editing = null; $('wTitle').value = $('wDesc').value = $('wEnd').value = ''; toast('Avertissement enregistré', 'success'); loadWarnings(); }
}
loadWarnings();
setInterval(loadWarnings, 600000);

async function signIn() {
  const res = await post('/api/login', { code: $('code').value });
  if (res.ok) { $('code').value = ''; toast('Compte connecté', 'success'); loadWarnings(); }
}

function render() {
  const s = state.settings;
  $('accOut').hidden = !!state.account;
  $('accIn').hidden = !state.account;
  $('accEmail').textContent = state.account || '';
  $('accountBtn').textContent = state.account ? '👤 ' + state.account.split('@')[0] : '👤 Compte';
  applyUi(state.ui);
  if (state.os === 'macos') $('pcText').placeholder = "Lien ou texte pour le téléphone (ou ⌘V d'une image)";
  $('pcName').textContent = state.pc_name + ' • Prêt';
  if ($('qr').dataset.url !== state.url) { $('qr').dataset.url = state.url; $('qr').innerHTML = state.qr; $('url').textContent = state.url; }
  $('folder').textContent = state.folder; $('folder').title = state.folder;
  $('quickCopy').checked = s.auto_copy;
  const p = state.batches.find(b => b.approved === null);
  $('approve').classList.toggle('show', !!p);
  pendingId = p ? p.id : null;
  if (p) {
    $('mSender').textContent = p.sender || 'Téléphone';
    $('mTotal').textContent = p.total_size;
    $('mFiles').innerHTML = p.files.map(f => `<div class="row" style="flex-wrap:nowrap"><span class="item-info item-name">📄 ${esc(f.name)}</span><b>${f.size}</b></div>`).join('');
  }
  const key = JSON.stringify(state.items);
  if (key === listKey) return;
  listKey = key;
  const n = state.items.length;
  $('count').textContent = n + (n > 1 ? ' éléments' : ' élément');
  $('list').innerHTML = n ? state.items.slice().reverse().map(it => `<div class="item">
    <span style="font-size:20px">${it.kind === 'file' ? '📄' : '📋'}</span>
    <div class="item-info"><div class="item-name" title="${esc(it.name)}">${esc(it.name)}</div>
    <div class="muted" style="font-size:11px"><span class="badge">${it.direction === 'to_phone' ? 'PC → Mobile' : 'Mobile → PC'}</span> ${it.size_str} · ${it.time}</div></div>
    ${it.kind === 'text' ? `<button class="btn" data-copy="${it.id}">Copier</button>` : it.direction === 'to_pc' ? `<button class="btn" data-folder>📂</button>` : ''}
  </div>`).join('') : '<div class="empty">Aucun transfert pour l\'instant.<br>Scanne le QR Code ou dépose un fichier ici.</div>';
}

$('list').onclick = e => {
  const b = e.target.closest('button'); if (!b) return;
  if ('folder' in b.dataset) post('/api/open-folder');
  else { copyText(state.items.find(i => i.id == b.dataset.copy).name); flash(b, 'Copié'); }
};
$('url').onclick = () => post('/api/open-link', { target: 'server' });
$('copyUrl').onclick = () => { copyText(state.url); flash($('copyUrl'), '✅ Lien copié'); };

async function sendText() {
  const i = $('pcText'); if (!i.value.trim()) return;
  if ((await post('/api/text', { text: i.value })).ok) i.value = '';
}
document.addEventListener('paste', async e => {
  const files = [...e.clipboardData.files];
  if (files.length) {
    e.preventDefault();
    for (const f of files) {
      if (!f.type.startsWith('image/')) { alert('Pour les fichiers, utilise le glisser-déposer.'); continue; }
      const fd = new FormData(); fd.append('file', f, f.name || 'image.png');
      await fetch('/api/paste', { method: 'POST', body: fd });
    }
  } else if (!e.target.closest('input,textarea')) {
    const text = e.clipboardData.getData('text');
    if (text.trim()) post('/api/text', { text }); else post('/api/paste-clipboard');
  }
});
window.qdDrag = on => $('drop').classList.toggle('show', on);

function decide(accept) { if (pendingId !== null) post('/api/approve', { id: pendingId, accept }); }
function closeAll() { $('news').classList.remove('show'); $('settings').classList.remove('show'); }
document.addEventListener('keydown', e => { if (e.key === 'Escape') closeAll(); });
['news', 'settings'].forEach(id => $(id).onclick = e => { if (e.target === $(id)) closeAll(); });

// ── Nouveautés (lues depuis CHANGELOG.md) ──
async function openNews() {
  closeAll();
  const md = await (await fetch('/api/changelog')).text();
  const kinds = { 'Nouveautés': ['new', '✨'], 'Modifications': ['changed', '🔄'], 'Corrections': ['fixed', '🐛'] };
  const versions = [];
  for (const line of md.split('\n').map(l => l.trim())) {
    if (line.startsWith('## ')) versions.push({ v: line.slice(3), s: [] });
    else if (line.startsWith('### ')) versions.at(-1).s.push({ t: line.slice(4), i: [] });
    else if (line.startsWith('- ')) versions.at(-1).s.at(-1).i.push(line.slice(2));
  }
  $('newsBody').innerHTML = versions.map((v, n) => `<article class="cl-entry ${n ? '' : 'current'}">
    <div class="row"><span class="brand-name">v${esc(v.v)}</span>${n ? '' : '<span class="badge current-ver">Version actuelle</span>'}<div class="spacer"></div><button class="btn" data-all>Tout déplier</button></div>
    ${v.s.map(s => `<div class="cl-sec ${kinds[s.t][0]}"><button class="cl-head" aria-expanded="false">${kinds[s.t][1]} ${s.t}<span class="cl-count">${s.i.length}</span>▾</button>
      <div class="cl-content"><ul>${s.i.map(i => `<li>${esc(i)}</li>`).join('')}</ul></div></div>`).join('')}
  </article>`).join('');
  $('news').classList.add('show');
}
$('newsBody').onclick = e => {
  const b = e.target.closest('button'); if (!b) return;
  const card = b.closest('.cl-entry'), secs = [...card.querySelectorAll('.cl-sec')];
  if ('all' in b.dataset) { const open = !secs.every(s => s.classList.contains('expanded')); secs.forEach(s => s.classList.toggle('expanded', open)); }
  else b.parentElement.classList.toggle('expanded');
  secs.forEach(s => s.firstElementChild.setAttribute('aria-expanded', s.classList.contains('expanded')));
  card.querySelector('[data-all]').textContent = secs.every(s => s.classList.contains('expanded')) ? 'Tout replier' : 'Tout déplier';
};

// ── Paramètres ──
const TABS = ['🚀 Performance', '🎨 Apparence', '📡 Transferts', 'ℹ️ À propos'];
const seg = (key, opts) => `<div class="seg-group">${opts.map(([v, l]) => `<button class="seg ${state.settings[key] === v ? 'on' : ''}" data-key="${key}" data-val="${v}">${l}</button>`).join('')}</div>`;
const field = (label, html) => `<div class="field"><b>${label}</b>${html}</div>`;
const chk = (key, label) => `<label class="chk"><input type="checkbox" data-key="${key}" ${state.settings[key] ? 'checked' : ''}>${label}</label>`;
const range = (key, label, min, max, unit) => field(`${label} : <span id="v_${key}">${state.settings[key]}${unit}</span>`, `<input type="range" min="${min}" max="${max}" value="${state.settings[key]}" data-key="${key}" oninput="$('v_${key}').textContent=this.value+'${unit}'">`);

function drawSettings() {
  const s = state.settings, r = resolveUi(s);
  $('tabs').innerHTML = TABS.map((t, i) => `<button class="set-tab ${i === tab ? 'on' : ''}" data-tab="${i}">${t}</button>`).join('');
  const shown = { ...s, anim: r.anim }; state.settings = shown;
  const panes = [
    () => field('Profil', seg('profile', [['auto','Auto'],['performance','Performance'],['balanced','Équilibré'],['graphics','Graphismes'],['custom','Personnalisé']]))
      + `<fieldset ${s.profile === 'custom' ? '' : 'disabled'}>` + field("Niveau d'animations", seg('anim', [['off','Aucune'],['subtle','Discrètes'],['normal','Normales'],['lively','Dynamiques']]))
      + range('blur', 'Flou du verre dépoli', 0, 32, ' px') + range('opacity', 'Opacité des panneaux', 50, 100, ' %') + chk('grad_hover', 'Hovers à dégradés animés') + '</fieldset>',
    () => field('Thème', seg('theme', [['light','Clair'],['dark','Sombre'],['amoled','AMOLED']]))
      + field('Palette d\'accent', `<div class="row" style="gap:14px;padding:4px">${[['cyan','#0284c7','#10b981','Cyan / Émeraude'],['violet','#7c3aed','#ec4899','Violet / Rose'],['blue','#2f5bea','#06b6d4','Bleu / Cyan'],['orange','#ea580c','#f59e0b','Orange / Ambre']].map(([v,a,b,l]) => `<button class="sw ${s.accent === v ? 'on' : ''}" title="${l}" aria-label="${l}" style="background:linear-gradient(135deg,${a},${b})" data-key="accent" data-val="${v}"></button>`).join('')}</div>`)
      + field('Coins', seg('corners', [['square','Droits'],['normal','Normaux'],['round','Arrondis']])),
    () => field('Dossier de réception', `<div class="path">${esc(state.folder)}</div><div class="row"><button class="btn" data-post="/api/choose-dir">Changer…</button><button class="btn" data-post="/api/reset-dir">Réinitialiser</button></div>`)
      + chk('confirm', 'Demander confirmation avant réception') + chk('auto_copy', 'Auto-copie dans le presse-papiers') + chk('token', 'Sécurité par jeton dans le QR Code') + chk('tray', state.os === 'macos' ? 'Garder dans la barre des menus à la fermeture' : 'Réduire dans la barre des tâches à la fermeture'),
    () => `<p><span class="brand-name">Skript QuickDrop</span><br>Version ${state.version}</p>` + field('Dossier des paramètres', `<div class="path">${esc(state.config_dir)}</div>`) + `<button class="btn btn-primary" data-news>Voir le changelog complet</button>`
  ];
  $('pane').innerHTML = panes[tab]();
  state.settings = s;
}
function openSettings() { if (!state) return; closeAll(); drawSettings(); $('settings').classList.add('show'); }
async function set(key, value) {
  const next = { ...state.settings, [key]: value };
  // En passant en « Personnalisé », on part des réglages actuellement visibles
  if (key === 'profile' && value === 'custom') { const r = resolveUi(state.settings); Object.assign(next, { anim: r.anim, blur: r.blur, opacity: r.opacity, grad_hover: r.grad_hover }); }
  state.settings = next; applyUi(next);
  if ($('settings').classList.contains('show')) drawSettings();
  const res = await post('/api/settings', next);
  if (!res.ok) alert('Réglage non enregistré : ' + await res.text());
}
$('settings').addEventListener('click', e => {
  const b = e.target.closest('button'); if (!b) return;
  if (b.dataset.tab) { tab = +b.dataset.tab; drawSettings(); }
  else if (b.dataset.val) set(b.dataset.key, b.dataset.val);
  else if (b.dataset.post) post(b.dataset.post);
  else if ('news' in b.dataset) openNews();
});
$('settings').addEventListener('change', e => {
  const i = e.target; if (i.dataset.key) set(i.dataset.key, i.type === 'checkbox' ? i.checked : +i.value);
});

new EventSource('/api/events').onmessage = e => {
  const folder = state && state.folder;
  state = JSON.parse(e.data); render();
  if (folder !== state.folder && $('settings').classList.contains('show')) drawSettings();
  setTimeout(() => $('splash').classList.add('out'), 700);
};
</script></body></html>"##;

const MOBILE_HTML: &str = r##"<!doctype html>
<html lang="fr"><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Skript QuickDrop</title>
<style>/*CSS*/
body{display:flex;flex-direction:column;gap:14px;padding:16px 16px 40px;font-size:15px}
.card{padding:16px}.btn{padding:12px 14px;font-size:14px}.wide{width:100%}
.zone{display:block;text-align:center;border:2px dashed var(--accent);border-radius:var(--r-ctl);padding:20px;margin:12px 0;background:var(--accent-soft);cursor:pointer}
textarea{width:100%;margin:10px 0}.item{margin-top:8px}
.progress{height:8px;border-radius:99px;background:var(--soft);overflow:hidden;margin-top:10px;display:none}
.progress i{display:block;height:100%;width:0;background:linear-gradient(90deg,var(--accent),var(--accent-2))}
#status{text-align:center;margin-top:8px;font-weight:600}.ver{position:fixed;left:14px;bottom:8px;font-size:11px}
</style></head><body>
<div class="card"><div class="brand-name">Skript QuickDrop</div><div class="muted" id="title">Connexion au PC…</div>
  <label class="zone">📁<br><b>Choisir des photos, vidéos ou fichiers</b><br><span class="muted">10 Go maximum par envoi</span><input id="files" type="file" multiple hidden></label>
  <div id="preview" class="muted" style="margin-bottom:10px;word-break:break-all"></div>
  <button class="btn btn-primary wide" id="send">Envoyer vers le PC</button>
  <div class="progress" id="prog"><i id="bar"></i></div><div id="status" role="status"></div></div>
<a class="btn btn-primary" href="/radar">📡 Envoyer / recevoir entre appareils</a>
<div class="card"><b>Envoyer un lien ou un texte</b><textarea id="txt" maxlength="5000" rows="2" placeholder="Colle un lien ou un message ici…"></textarea><button class="btn btn-primary wide" id="sendTxt">Envoyer au PC</button></div>
<div class="card"><b>Partagés par le PC</b><a class="btn btn-primary wide" id="all" href="/download-all" style="margin-top:10px;display:none">Tout télécharger (.zip)</a><div id="items"></div></div>
<div class="ver muted">v1.2.0</div>
<script>/*JS*/
let waiting = null, items = [];
const say = t => $('status').textContent = t;
const size = b => b >= 1073741824 ? (b/1073741824).toFixed(2)+' Go' : b >= 1048576 ? (b/1048576).toFixed(1)+' Mo' : Math.ceil(b/1024)+' Ko';
function done(msg) { waiting = null; $('send').disabled = false; say(msg); }

$('files').onchange = () => {
  const f = [...$('files').files];
  $('preview').innerHTML = f.map(x => `• ${esc(x.name)} (${size(x.size)})`).join('<br>');
};
$('send').onclick = async () => {
  const files = [...$('files').files];
  if (!files.length) return say('Choisis au moins un fichier.');
  $('send').disabled = true;
  try {
    const res = await post('/api/request-upload', { sender: navigator.platform || 'Téléphone', files: files.map(f => [f.name, f.size]) });
    if (!res.ok) return done('❌ ' + (res.status === 401 ? 'Scanne à nouveau le QR Code.' : await res.text()));
    const { id, approved } = await res.json();
    if (approved) return upload(id, files);
    waiting = { id, files }; say('⏳ En attente de validation sur le PC…');
  } catch (_) { done('❌ PC injoignable.'); }
};
function upload(id, files) {
  waiting = null; say('🚀 Envoi en cours…');
  $('prog').style.display = 'block'; $('bar').style.width = '0';
  const fd = new FormData(); files.forEach(f => fd.append('file', f));
  const x = new XMLHttpRequest();
  x.open('POST', '/?batch=' + id);
  x.upload.onprogress = e => { if (e.lengthComputable) $('bar').style.width = (100 * e.loaded / e.total) + '%'; };
  x.onload = () => {
    if (x.status !== 200) return done('❌ ' + (x.responseText || 'Échec du transfert'));
    $('files').value = ''; $('preview').textContent = ''; done('✅ Fichiers reçus sur le PC.');
  };
  x.onerror = () => done('❌ Connexion interrompue.');
  x.send(fd);
}
$('sendTxt').onclick = async () => {
  if (!$('txt').value.trim()) return;
  const res = await post('/api/text', { text: $('txt').value });
  if (res.ok) $('txt').value = '';
  flash($('sendTxt'), res.ok ? '✅ Envoyé' : '❌ Échec, scanne à nouveau le QR Code');
};
$('items').onclick = e => {
  const b = e.target.closest('button'); if (!b) return;
  copyText(items.find(i => i.id == b.dataset.id).name); flash(b, 'Copié');
};
const feed = new EventSource('/api/events');
feed.onerror = () => $('title').textContent = 'Connexion perdue. Scanne à nouveau le QR Code si cela persiste.';
feed.onmessage = e => {
  const s = JSON.parse(e.data);
  applyUi(s.ui);
  $('title').textContent = 'Connecté à ' + s.pc_name;
  items = s.items.slice().reverse();
  $('all').style.display = items.filter(i => i.kind === 'file').length > 1 ? 'flex' : 'none';
  $('items').innerHTML = items.length ? items.map(i => `<div class="item"><div class="item-info"><div style="word-break:break-all">${i.kind === 'file' ? '📄' : '📋'} ${esc(i.name)}</div><div class="muted">${i.size_str} · ${i.time}</div></div>
    ${i.kind === 'file' ? `<a class="btn btn-primary" href="/download/${i.id}">Télécharger</a>` : `<button class="btn" data-id="${i.id}">Copier</button>`}</div>`).join('') : '<div class="empty">Rien pour le moment.</div>';
  if (waiting) {
    const b = s.batches.find(b => b.id === waiting.id);
    if (!b) done('❌ Demande expirée, réessaie.');
    else if (b.approved === false) done('❌ Transfert refusé par le PC.');
    else if (b.approved === true) upload(waiting.id, waiting.files);
  }
};
</script></body></html>"##;
