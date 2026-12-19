//! Compte Skript Apps : connexion par code à 6 chiffres affiché par le site.
use serde_json::{json, Value};
use std::{fs, path::Path, time::Duration};

const SITE: &str = "https://web.skript-apps.workers.dev";

/// Ok(session) ou Err((session_refusée, message)).
async fn call(path: &str, body: Value) -> Result<Value, (bool, String)> {
    let offline = |_| (false, "Site injoignable, vérifie ta connexion".to_string());
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(offline)?;
    let res = client.post(format!("{SITE}{path}")).json(&body).send().await.map_err(offline)?;
    let status = res.status();
    let data: Value = res.json().await.unwrap_or_default();
    if status.is_success() && data["refresh_token"].is_string() {
        Ok(data)
    } else {
        Err((status.as_u16() == 401, data["error"].as_str().unwrap_or("Connexion impossible").to_string()))
    }
}

fn save(dir: &Path, session: &Value) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("account.json");
    let data = json!({ "email": session["user"]["email"], "refresh_token": session["refresh_token"] });
    fs::write(&path, data.to_string())?;
    #[cfg(unix)]
    fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(())
}

fn load(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(dir.join("account.json")).ok()?).ok()
}

pub fn email(dir: &Path) -> Option<String> {
    load(dir)?["email"].as_str().map(String::from)
}

pub fn logout(dir: &Path) {
    let _ = fs::remove_file(dir.join("account.json"));
}

pub async fn login(dir: &Path, code: &str) -> Result<(), String> {
    let session = call("/api/app/login", json!({ "app": "skript-quickdrop", "code": code })).await.map_err(|e| e.1)?;
    save(dir, &session).map_err(|e| e.to_string())
}

/// Au lancement : renouvelle la session ; l'oublie seulement si le site la refuse.
pub async fn refresh(dir: &Path) {
    let Some(token) = load(dir).map(|a| a["refresh_token"].clone()) else { return };
    match call("/api/app/refresh", json!({ "refresh_token": token })).await {
        Ok(session) => { let _ = save(dir, &session); }
        Err((true, _)) => logout(dir),
        Err(_) => {}
    }
}

/// Lit ou modifie les avertissements ; `change` à None = lecture.
pub async fn warnings(dir: &Path, change: Option<Value>) -> Result<Value, String> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let url = format!("{SITE}/api/app/warnings");
    let mut req = match &change { Some(c) => client.post(url).json(c), None => client.get(url) };
    // Un jeton frais à chaque appel ; le jeton de renouvellement change, on le réenregistre
    if let Some(token) = load(dir).map(|a| a["refresh_token"].clone()) {
        if let Ok(session) = call("/api/app/refresh", json!({ "refresh_token": token })).await {
            let _ = save(dir, &session);
            req = req.bearer_auth(session["access_token"].as_str().unwrap_or_default());
        }
    }
    let res = req.send().await.map_err(|_| "Site injoignable".to_string())?;
    let ok = res.status().is_success();
    let data: Value = res.json().await.map_err(|_| "Réponse invalide".to_string())?;
    if ok { Ok(data) } else { Err(data["error"].as_str().unwrap_or("Refusé").to_string()) }
}

/// Jeton d'accès gardé en mémoire : évite de renouveler la session à chaque interrogation.
static ACCESS: tokio::sync::Mutex<Option<(String, String, std::time::Instant)>> = tokio::sync::Mutex::const_new(None);

async fn access(dir: &Path) -> Option<String> {
    let mut cache = ACCESS.lock().await;
    let email = email(dir)?;
    if let Some((owner, token, at)) = cache.as_ref() {
        if *owner == email && at.elapsed() < Duration::from_secs(2400) { return Some(token.clone()); }
    }
    let refresh = load(dir)?["refresh_token"].clone();
    let session = call("/api/app/refresh", json!({ "refresh_token": refresh })).await.ok()?;
    save(dir, &session).ok()?;
    let token = session["access_token"].as_str()?.to_string();
    *cache = Some((email, token.clone(), std::time::Instant::now()));
    Some(token)
}

/// Requête au site avec le compte connecté.
pub async fn api(dir: &Path, path: &str, body: Option<Value>, device: &str) -> Result<Value, String> {
    let token = access(dir).await.ok_or("Connecte-toi à ton compte Skript pour envoyer par Internet")?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    let url = format!("{SITE}{path}");
    let req = match &body { Some(b) => client.post(url).json(b), None => client.get(url).header("x-device", device) };
    let res = req.bearer_auth(token).send().await.map_err(|_| "Site injoignable".to_string())?;
    let ok = res.status().is_success();
    let data: Value = res.json().await.map_err(|_| "Réponse invalide".to_string())?;
    if ok { Ok(data) } else { Err(data["error"].as_str().unwrap_or("Refusé").to_string()) }
}

static ADMIN: std::sync::Mutex<Option<(String, bool, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Le compte connecté est-il administrateur ? Vérifié auprès de Supabase, mémorisé 5 minutes.
pub async fn is_admin(dir: &Path) -> bool {
    let Some(mail) = email(dir) else { return false };
    if let Some((owner, admin, at)) = ADMIN.lock().unwrap().as_ref() {
        if *owner == mail && at.elapsed() < Duration::from_secs(300) { return *admin; }
    }
    let admin = api(dir, "/api/app/online", Some(json!({ "action": "stats" })), "").await.map(|v| v["admin"] == true).unwrap_or(false);
    *ADMIN.lock().unwrap() = Some((mail, admin, std::time::Instant::now()));
    admin
}
