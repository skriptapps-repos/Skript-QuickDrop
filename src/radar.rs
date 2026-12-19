//! Radar : envoi d'un appareil à n'importe quel autre, le PC servant de relais sur le réseau local.
use super::*;
use axum::body::Body;
use futures_util::StreamExt;
use std::{collections::HashMap, sync::LazyLock, time::Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Serialize)]
struct Offer { id: u64, from: String, from_name: String, to: String, name: String, size: u64, status: &'static str }
struct Peer { name: String, kind: String, ready: bool, seen: Instant }
#[derive(Default)]
struct Radar { peers: HashMap<String, Peer>, offers: Vec<Offer>, next: u64 }
const MAX_FILE: u64 = 1024 * 1024 * 1024; // 1 Go, sauf administrateurs
static RADAR: LazyLock<Mutex<Radar>> = LazyLock::new(Default::default);

#[derive(Deserialize)]
struct Hello { id: String, name: String, kind: String, ready: bool }

async fn sync(State(state): State<Shared>, Extension(client): Extension<Client>, Json(h): Json<Hello>) -> Response {
    let account = client.local.then(|| account::email(&state.config_dir)).flatten();
    let (name, kind) = match account { Some(e) => (e.split('@').next().unwrap_or("").to_string(), "account".into()), None => (h.name, h.kind) };
    let mut r = RADAR.lock().unwrap();
    r.peers.insert(h.id.clone(), Peer { name, kind, ready: h.ready, seen: Instant::now() });
    r.peers.retain(|_, p| p.seen.elapsed().as_secs() < 6);
    let peers: Vec<_> = r.peers.iter().filter(|(id, p)| **id != h.id && p.ready).map(|(id, p)| json!({ "id": id, "name": p.name, "kind": p.kind })).collect();
    let offers: Vec<_> = r.offers.iter().filter(|o| o.to == h.id || o.from == h.id).cloned().collect();
    Json(json!({ "peers": peers, "offers": offers })).into_response()
}

#[derive(Deserialize)]
struct New { from: String, to: String, name: String, size: u64 }

async fn offer(State(state): State<Shared>, Extension(client): Extension<Client>, Json(n): Json<New>) -> Response {
    let unlimited = client.local && account::is_admin(&state.config_dir).await;
    let mut r = RADAR.lock().unwrap();
    let Some(from_name) = r.peers.get(&n.from).map(|p| p.name.clone()) else { return StatusCode::CONFLICT.into_response() };
    if (!unlimited && n.size > MAX_FILE) || r.offers.len() >= 500 { return (StatusCode::PAYLOAD_TOO_LARGE, "Fichier limité à 1 Go").into_response(); }
    r.next += 1;
    let id = r.next;
    r.offers.push(Offer { id, from: n.from, from_name, to: n.to, name: sanitize_name(&n.name), size: n.size, status: "wait" });
    Json(json!({ "id": id })).into_response()
}

#[derive(Deserialize)]
struct Answer { id: u64, me: String, accept: bool }

async fn answer(Json(a): Json<Answer>) -> StatusCode {
    let mut r = RADAR.lock().unwrap();
    match r.offers.iter_mut().find(|o| o.id == a.id && o.to == a.me && o.status == "wait") {
        Some(o) => { o.status = if a.accept { "accepted" } else { "refused" }; StatusCode::NO_CONTENT }
        None => StatusCode::NOT_FOUND,
    }
}

fn temp(state: &Shared, id: u64) -> PathBuf { state.temp_dir.join(format!("radar-{id}")) }

/// Passe une offre d'un état à un autre et la renvoie.
fn step(id: u64, from: &str, to: &'static str) -> Option<Offer> {
    let mut r = RADAR.lock().unwrap();
    let o = r.offers.iter_mut().find(|o| o.id == id && o.status == from)?;
    o.status = to;
    Some(o.clone())
}

async fn put(State(state): State<Shared>, UrlPath(id): UrlPath<u64>, body: Body) -> StatusCode {
    let Some(o) = step(id, "accepted", "sending") else { return StatusCode::FORBIDDEN };
    let path = temp(&state, id);
    let written: io::Result<bool> = async {
        std::fs::create_dir_all(&state.temp_dir)?;
        let mut file = tokio::fs::File::create(&path).await?;
        let (mut stream, mut total) = (body.into_data_stream(), 0u64);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(io::Error::other)?;
            total += chunk.len() as u64;
            if total > o.size { return Ok(false); }
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(total == o.size)
    }.await;
    if matches!(written, Ok(true)) { step(id, "sending", "ready"); return StatusCode::NO_CONTENT; }
    let _ = std::fs::remove_file(path);
    step(id, "sending", "failed");
    StatusCode::BAD_REQUEST
}

#[derive(Deserialize)]
struct Me { me: String }

/// PC : range le fichier dans le dossier de réception. Autres appareils : le télécharge.
async fn get_file(State(state): State<Shared>, Extension(client): Extension<Client>, UrlPath(id): UrlPath<u64>, Query(q): Query<Me>) -> Response {
    let found = RADAR.lock().unwrap().offers.iter().find(|o| o.id == id && o.to == q.me && o.status == "ready").cloned();
    let Some(o) = found else { return StatusCode::NOT_FOUND.into_response() };
    let path = temp(&state, id);
    let Ok(mut file) = tokio::fs::File::open(&path).await else { return StatusCode::NOT_FOUND.into_response() };
    if client.local {
        // Même disque : on déplace le fichier au lieu de le recopier
        drop(file);
        if let Ok((placeholder, dest)) = create_unique(&state.download_dir(), &o.name) {
            drop(placeholder);
            let _ = std::fs::remove_file(&dest);
            if std::fs::rename(&path, &dest).is_ok() { step(id, "ready", "done"); return StatusCode::NO_CONTENT.into_response(); }
        }
        let Ok(reopened) = tokio::fs::File::open(&path).await else { return StatusCode::NOT_FOUND.into_response() };
        file = reopened;
        let saved: io::Result<()> = async {
            let (dest, dest_path) = create_unique(&state.download_dir(), &o.name)?;
            let mut dest = tokio::fs::File::from_std(dest);
            let mut buf = vec![0; 1 << 16];
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 { break; }
                if let Err(e) = dest.write_all(&buf[..n]).await { let _ = std::fs::remove_file(&dest_path); return Err(e); }
            }
            dest.flush().await
        }.await;
        if saved.is_err() { return (StatusCode::INTERNAL_SERVER_ERROR, "Écriture impossible").into_response(); }
        step(id, "ready", "done");
        let _ = std::fs::remove_file(path);
        return StatusCode::NO_CONTENT.into_response();
    }
    step(id, "ready", "done");
    // Le fichier temporaire reste jusqu'au nettoyage du dossier temporaire à la fermeture
    let ascii: String = o.name.chars().map(|c| if c.is_ascii_alphanumeric() || " .-_()".contains(c) { c } else { '_' }).collect();
    ([(header::CONTENT_TYPE, "application/octet-stream".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{ascii}\""))],
        Body::from_stream(tokio_util::io::ReaderStream::new(file))).into_response()
}

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/radar", get(|| async { page(include_str!("radar.html")) }))
        .route("/api/radar/sync", post(sync))
        .route("/api/radar/offer", post(offer))
        .route("/api/radar/answer", post(answer))
        .route("/api/radar/file/:id", get(get_file).put(put))
}

fn reply(r: Result<serde_json::Value, String>) -> Response {
    match r { Ok(v) => Json(v).into_response(), Err(e) => (StatusCode::BAD_REQUEST, e).into_response() }
}
async fn online(State(state): State<Shared>, Json(b): Json<serde_json::Value>) -> Response {
    reply(account::api(&state.config_dir, "/api/app/online", Some(b), "").await)
}
#[derive(Deserialize)]
struct Query2 { device: Option<String> }
async fn turn(State(state): State<Shared>, Query(q): Query<Query2>) -> Response {
    reply(account::api(&state.config_dir, "/api/app/turn", None, &q.device.unwrap_or_default()).await)
}
async fn limit(State(state): State<Shared>) -> Response {
    Json(json!({ "max": if account::is_admin(&state.config_dir).await { None } else { Some(MAX_FILE) } })).into_response()
}

static RECEIVING: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Default::default);
#[derive(Deserialize)]
struct Chunk { id: String, name: Option<String>, last: Option<bool>, abort: Option<bool> }

/// Reçoit un fichier Internet morceau par morceau et l'écrit directement sur le disque (pas de copie en mémoire).
async fn chunk(State(state): State<Shared>, Query(q): Query<Chunk>, body: Body) -> StatusCode {
    let path = {
        let mut map = RECEIVING.lock().unwrap();
        if q.abort == Some(true) { if let Some(p) = map.remove(&q.id) { let _ = std::fs::remove_file(p); } return StatusCode::NO_CONTENT; }
        match map.get(&q.id) {
            Some(p) => p.clone(),
            None => {
                let name = sanitize_name(&q.name.clone().unwrap_or_default());
                let Ok((_created, p)) = create_unique(&state.download_dir(), &name) else { return StatusCode::INTERNAL_SERVER_ERROR };
                map.insert(q.id.clone(), p.clone());
                p
            }
        }
    };
    let Ok(mut file) = tokio::fs::OpenOptions::new().append(true).open(&path).await else { return StatusCode::INTERNAL_SERVER_ERROR };
    let mut stream = body.into_data_stream();
    while let Some(Ok(bytes)) = stream.next().await {
        if file.write_all(&bytes).await.is_err() { return StatusCode::INTERNAL_SERVER_ERROR; }
    }
    if file.flush().await.is_err() { return StatusCode::INTERNAL_SERVER_ERROR; }
    if q.last == Some(true) { RECEIVING.lock().unwrap().remove(&q.id); }
    StatusCode::NO_CONTENT
}

/// Routes réservées à la fenêtre du PC : elles utilisent le compte connecté.
pub fn desktop_routes() -> Router<Shared> {
    Router::new()
        .route("/account", get(|| async { page(include_str!("account.html")) })).route("/api/online", post(online)).route("/api/online/turn", get(turn)).route("/api/online/chunk", post(chunk)).route("/api/limit", get(limit))
}

/// Pages Radar et Compte : même feuille de style, mêmes thèmes et même logo que l'écran principal.
fn page(html: &str) -> Html<String> {
    let logo = DESKTOP_HTML.lines().find(|l| l.starts_with("const LOGO")).unwrap_or("const LOGO = '';");
    Html(html.replace("/*CSS*/", CSS).replace("/*JS*/", COMMON_JS).replace("/*LOGO*/", logo))
}
