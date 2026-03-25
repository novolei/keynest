use aes_gcm_siv::{
    Aes256GcmSiv, KeyInit, Nonce,
    aead::{Aead, generic_array::GenericArray},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    io::Write,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tauri::{
    menu::MenuEvent,
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use thiserror::Error;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use uuid::Uuid;

const METADATA_FILE: &str = "entries.json";
const SECRETS_FILE: &str = "secrets.json";
const VAULT_KEY_FILE: &str = "vault.key";

type SharedStore = Arc<Mutex<MetadataStore>>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum EntryKind {
    Model,
    Service,
    Infra,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyEntry {
    id: String,
    name: String,
    provider: String,
    key_hint: String,
    endpoint: Option<String>,
    notes: Option<String>,
    tags: Vec<String>,
    favorite: bool,
    kind: EntryKind,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_copied_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
struct KeyEntryInput {
    id: Option<String>,
    name: String,
    provider: String,
    secret: String,
    endpoint: Option<String>,
    notes: Option<String>,
    tags: Vec<String>,
    favorite: bool,
    kind: EntryKind,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct MetadataStore {
    entries: Vec<KeyEntry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SecretStore {
    entries: std::collections::HashMap<String, EncryptedSecret>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedSecret {
    nonce: String,
    ciphertext: String,
}

#[derive(Debug, Clone, Serialize)]
struct ContextSnapshot {
    clipboard_text: String,
    active_app: Option<String>,
    page_title: Option<String>,
    page_url: Option<String>,
    provider_guess: Option<String>,
    key_candidate: bool,
}

#[derive(Debug, Error)]
enum VaultError {
    #[error("storage location unavailable")]
    MissingAppDataDir,
    #[error("entry not found")]
    NotFound,
    #[error("name and provider are required")]
    MissingRequiredFields,
    #[error("secret is required for new entries")]
    MissingSecretForCreate,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("crypto error: {0}")]
    Crypto(String),
    #[error("automation failed: {0}")]
    Automation(String),
}

impl Serialize for VaultError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

#[tauri::command]
fn list_entries(store: State<'_, SharedStore>) -> Result<Vec<KeyEntry>, VaultError> {
    let mut entries = store
        .lock()
        .map_err(|_| VaultError::Io(std::io::Error::other("store poisoned")))?
        .entries
        .clone();

    entries.sort_by(|left, right| {
        right
            .favorite
            .cmp(&left.favorite)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });

    Ok(entries)
}

#[tauri::command]
fn collect_context_snapshot() -> Result<ContextSnapshot, VaultError> {
    let clipboard_text = read_clipboard_text().unwrap_or_default();
    let browser_context = read_browser_context().unwrap_or_default();
    let provider_guess = guess_provider(
        &clipboard_text,
        browser_context.active_app.as_deref(),
        browser_context.page_title.as_deref(),
        browser_context.page_url.as_deref(),
    );

    Ok(ContextSnapshot {
        key_candidate: looks_like_secret(&clipboard_text),
        clipboard_text,
        active_app: browser_context.active_app,
        page_title: browser_context.page_title,
        page_url: browser_context.page_url,
        provider_guess,
    })
}

#[tauri::command]
fn save_entry(
    app: AppHandle,
    store: State<'_, SharedStore>,
    input: KeyEntryInput,
) -> Result<KeyEntry, VaultError> {
    if input.name.trim().is_empty() || input.provider.trim().is_empty() {
        return Err(VaultError::MissingRequiredFields);
    }

    let mut metadata = store
        .lock()
        .map_err(|_| VaultError::Io(std::io::Error::other("store poisoned")))?;

    let now = Utc::now();
    let app_dir = ensure_app_dir(&app)?;
    let normalized_tags = normalize_tags(&input.tags);
    let endpoint = normalize_optional(input.endpoint.as_deref());
    let notes = normalize_optional(input.notes.as_deref());

    let saved = if let Some(existing_id) = input.id.as_deref() {
        let position = metadata
            .entries
            .iter()
            .position(|entry| entry.id == existing_id)
            .ok_or(VaultError::NotFound)?;

        let existing = &mut metadata.entries[position];
        existing.name = input.name.trim().to_string();
        existing.provider = input.provider.trim().to_string();
        existing.endpoint = endpoint;
        existing.notes = notes;
        existing.tags = normalized_tags;
        existing.favorite = input.favorite;
        existing.kind = input.kind;
        existing.updated_at = now;

        if !input.secret.trim().is_empty() {
          write_secret(&app_dir, existing_id, input.secret.trim())?;
          existing.key_hint = mask_secret(input.secret.trim());
        }

        existing.clone()
    } else {
        if input.secret.trim().is_empty() {
            return Err(VaultError::MissingSecretForCreate);
        }

        let id = Uuid::new_v4().to_string();
        write_secret(&app_dir, &id, input.secret.trim())?;

        let entry = KeyEntry {
            id: id.clone(),
            name: input.name.trim().to_string(),
            provider: input.provider.trim().to_string(),
            key_hint: mask_secret(input.secret.trim()),
            endpoint,
            notes,
            tags: normalized_tags,
            favorite: input.favorite,
            kind: input.kind,
            created_at: now,
            updated_at: now,
            last_copied_at: None,
        };

        metadata.entries.push(entry.clone());
        entry
    };

    persist_store(&app_dir, &metadata)?;
    Ok(saved)
}

#[tauri::command]
fn get_secret(app: AppHandle, id: &str) -> Result<String, VaultError> {
    let app_dir = ensure_app_dir(&app)?;
    read_secret(&app_dir, id)
}

#[tauri::command]
fn copy_secret(
    app: AppHandle,
    store: State<'_, SharedStore>,
    id: &str,
) -> Result<(), VaultError> {
    let app_dir = ensure_app_dir(&app)?;
    let secret = read_secret(&app_dir, id)?;

    write_to_clipboard(&secret)?;

    let mut metadata = store
        .lock()
        .map_err(|_| VaultError::Io(std::io::Error::other("store poisoned")))?;
    let entry = metadata
        .entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or(VaultError::NotFound)?;
    entry.last_copied_at = Some(Utc::now());
    entry.updated_at = Utc::now();

    let app_dir = ensure_app_dir(&app)?;
    persist_store(&app_dir, &metadata)?;

    Ok(())
}

#[tauri::command]
fn delete_entry(app: AppHandle, store: State<'_, SharedStore>, id: &str) -> Result<(), VaultError> {
    let app_dir = ensure_app_dir(&app)?;
    delete_secret(&app_dir, id)?;

    let mut metadata = store
        .lock()
        .map_err(|_| VaultError::Io(std::io::Error::other("store poisoned")))?;
    let original_len = metadata.entries.len();
    metadata.entries.retain(|entry| entry.id != id);
    if metadata.entries.len() == original_len {
        return Err(VaultError::NotFound);
    }

    persist_store(&app_dir, &metadata)?;
    Ok(())
}

fn ensure_app_dir(app: &AppHandle) -> Result<PathBuf, VaultError> {
    let app_dir = app
        .path()
        .app_data_dir()
        .map_err(|_| VaultError::MissingAppDataDir)?;
    fs::create_dir_all(&app_dir)?;
    Ok(app_dir)
}

fn metadata_file_path(root: &Path) -> PathBuf {
    root.join(METADATA_FILE)
}

fn secrets_file_path(root: &Path) -> PathBuf {
    root.join(SECRETS_FILE)
}

fn vault_key_file_path(root: &Path) -> PathBuf {
    root.join(VAULT_KEY_FILE)
}

fn load_store(root: &Path) -> Result<MetadataStore, VaultError> {
    let path = metadata_file_path(root);
    if !path.exists() {
        return Ok(MetadataStore::default());
    }

    let content = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

fn persist_store(root: &Path, store: &MetadataStore) -> Result<(), VaultError> {
    let path = metadata_file_path(root);
    let content = serde_json::to_string_pretty(store)?;
    fs::write(path, content)?;
    Ok(())
}

fn load_secret_store(root: &Path) -> Result<SecretStore, VaultError> {
    let path = secrets_file_path(root);
    if !path.exists() {
        return Ok(SecretStore::default());
    }

    let content = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

fn persist_secret_store(root: &Path, store: &SecretStore) -> Result<(), VaultError> {
    let path = secrets_file_path(root);
    let content = serde_json::to_string_pretty(store)?;
    fs::write(path, content)?;
    Ok(())
}

fn load_or_create_vault_key(root: &Path) -> Result<[u8; 32], VaultError> {
    let path = vault_key_file_path(root);
    if path.exists() {
        let encoded = fs::read_to_string(path)?;
        let bytes = BASE64
            .decode(encoded.trim())
            .map_err(|error| VaultError::Crypto(error.to_string()))?;
        let key: [u8; 32] = bytes
            .try_into()
            .map_err(|_| VaultError::Crypto("invalid vault key length".into()))?;
        return Ok(key);
    }

    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    fs::write(&path, BASE64.encode(key))?;
    Ok(key)
}

fn cipher_for_root(root: &Path) -> Result<Aes256GcmSiv, VaultError> {
    let key = load_or_create_vault_key(root)?;
    Ok(Aes256GcmSiv::new(GenericArray::from_slice(&key)))
}

fn write_secret(root: &Path, id: &str, secret: &str) -> Result<(), VaultError> {
    let cipher = cipher_for_root(root)?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, secret.as_bytes())
        .map_err(|error| VaultError::Crypto(error.to_string()))?;

    let mut store = load_secret_store(root)?;
    store.entries.insert(
        id.to_string(),
        EncryptedSecret {
            nonce: BASE64.encode(nonce_bytes),
            ciphertext: BASE64.encode(ciphertext),
        },
    );
    persist_secret_store(root, &store)
}

fn read_secret(root: &Path, id: &str) -> Result<String, VaultError> {
    let cipher = cipher_for_root(root)?;
    let store = load_secret_store(root)?;
    let encrypted = store.entries.get(id).ok_or(VaultError::NotFound)?;
    let nonce_bytes = BASE64
        .decode(&encrypted.nonce)
        .map_err(|error| VaultError::Crypto(error.to_string()))?;
    let ciphertext = BASE64
        .decode(&encrypted.ciphertext)
        .map_err(|error| VaultError::Crypto(error.to_string()))?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext.as_ref())
        .map_err(|error| VaultError::Crypto(error.to_string()))?;
    String::from_utf8(plaintext).map_err(|error| VaultError::Crypto(error.to_string()))
}

fn delete_secret(root: &Path, id: &str) -> Result<(), VaultError> {
    let mut store = load_secret_store(root)?;
    store.entries.remove(id);
    persist_secret_store(root, &store)
}

fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    let len = chars.len();
    if len <= 8 {
        return "••••••••".to_string();
    }

    let prefix: String = chars.iter().take(4).collect();
    let suffix: String = chars.iter().skip(len.saturating_sub(4)).collect();
    format!("{prefix}••••{suffix}")
}

fn normalize_optional(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut normalized = tags
        .iter()
        .map(|tag| tag.trim().to_lowercase())
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>();
    normalized.sort();
    normalized.dedup();
    normalized
}

pub fn run() {
    let shortcut = Shortcut::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::KeyK);
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        handle_shortcut_capture(app);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            let app_dir = ensure_app_dir(app.handle())?;
            let store = load_store(&app_dir)?;
            app.manage(Arc::new(Mutex::new(store)));
            app.global_shortcut().register(shortcut)?;
            setup_tray(app.handle())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_entries,
            save_entry,
            get_secret,
            copy_secret,
            delete_entry,
            collect_context_snapshot
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Keynest");
}

#[derive(Default)]
struct BrowserContext {
    active_app: Option<String>,
    page_title: Option<String>,
    page_url: Option<String>,
}

fn read_clipboard_text() -> Result<String, VaultError> {
    let output = Command::new("pbpaste")
        .output()
        .map_err(|error| VaultError::Automation(error.to_string()))?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(VaultError::Automation(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

fn read_browser_context() -> Result<BrowserContext, VaultError> {
    let active_app = run_osascript(
        r#"tell application "System Events" to get name of first application process whose frontmost is true"#,
    )?;

    let browser_script = match active_app.as_str() {
        "Google Chrome" => Some(
            r#"tell application "Google Chrome"
set theTitle to title of active tab of front window
set theURL to URL of active tab of front window
return theTitle & "||" & theURL
end tell"#,
        ),
        "Brave Browser" => Some(
            r#"tell application "Brave Browser"
set theTitle to title of active tab of front window
set theURL to URL of active tab of front window
return theTitle & "||" & theURL
end tell"#,
        ),
        "Microsoft Edge" => Some(
            r#"tell application "Microsoft Edge"
set theTitle to title of active tab of front window
set theURL to URL of active tab of front window
return theTitle & "||" & theURL
end tell"#,
        ),
        "Safari" => Some(
            r#"tell application "Safari"
set theTitle to name of front document
set theURL to URL of front document
return theTitle & "||" & theURL
end tell"#,
        ),
        "Arc" => Some(
            r#"tell application "Arc"
set theTitle to title of active tab of front window
set theURL to URL of active tab of front window
return theTitle & "||" & theURL
end tell"#,
        ),
        "Firefox" => Some(
            r#"tell application "System Events"
tell process "Firefox"
set theTitle to name of front window
return theTitle & "||"
end tell
end tell"#,
        ),
        _ => None,
    };

    let (page_title, page_url) = if let Some(script) = browser_script {
        match run_osascript(script) {
            Ok(raw) => {
                let mut parts = raw.splitn(2, "||");
                (
                    parts.next().map(|value| value.to_string()),
                    parts.next().map(|value| value.to_string()),
                )
            }
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };

    Ok(BrowserContext {
        active_app: Some(active_app),
        page_title,
        page_url,
    })
}

fn auto_save_snapshot(
    app: &AppHandle,
    store: &SharedStore,
    snapshot: ContextSnapshot,
) -> Result<(), VaultError> {
    let provider = snapshot
        .provider_guess
        .clone()
        .ok_or_else(|| VaultError::Automation("provider missing".into()))?;
    let secret = snapshot.clipboard_text.trim();
    if secret.is_empty() {
        return Ok(());
    }

    let now = Utc::now();
    let kind = detect_kind(&provider);
    let entry = KeyEntry {
        id: Uuid::new_v4().to_string(),
        name: format!("{provider} 自动采集 {}", now.format("%H:%M:%S")),
        provider: provider.clone(),
        key_hint: mask_secret(secret),
        endpoint: snapshot.page_url.clone(),
        notes: Some(
            [
                snapshot.active_app.as_ref().map(|value| format!("来源应用：{value}")),
                snapshot.page_title.as_ref().map(|value| format!("页面标题：{value}")),
                Some("自动采集：剪贴板识别".to_string()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n"),
        ),
        tags: vec!["自动采集".into()],
        favorite: false,
        kind,
        created_at: now,
        updated_at: now,
        last_copied_at: None,
    };

    let app_dir = ensure_app_dir(app)?;
    write_secret(&app_dir, &entry.id, secret)?;
    {
        let mut metadata = store
            .lock()
            .map_err(|_| VaultError::Io(std::io::Error::other("store poisoned")))?;
        metadata.entries.push(entry);
        persist_store(&app_dir, &metadata)?;
    }

    play_success_sound();
    app.emit("entries-updated", ())
        .map_err(|error| VaultError::Automation(error.to_string()))?;
    schedule_main_window_reveal(app.clone(), 2000);

    Ok(())
}

fn run_osascript(script: &str) -> Result<String, VaultError> {
    let output = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|error| VaultError::Automation(error.to_string()))?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(VaultError::Automation(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

fn looks_like_secret(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 16 || trimmed.contains(' ') {
        return false;
    }

    let common_prefixes = [
        "sk-",
        "sk-ant-",
        "ghp_",
        "gho_",
        "ghu_",
        "github_pat_",
        "hf_",
        "xai-",
        "claude-",
        "AIza",
        "sk-or-",
        "sk_live_",
        "sk_test_",
        "ya29.",
        "xoxb-",
        "xoxp-",
        "xoxc-",
        "SG.",
    ];

    common_prefixes.iter().any(|prefix| trimmed.starts_with(prefix))
        || trimmed.chars().all(|ch| ch.is_ascii_alphanumeric() || "-_".contains(ch))
}

fn guess_provider(
    clipboard_text: &str,
    active_app: Option<&str>,
    page_title: Option<&str>,
    page_url: Option<&str>,
) -> Option<String> {
    let combined = [
        clipboard_text,
        active_app.unwrap_or_default(),
        page_title.unwrap_or_default(),
        page_url.unwrap_or_default(),
    ]
    .join(" ")
    .to_lowercase();

    let rules = [
        ("openai", "OpenAI"),
        ("chatgpt", "OpenAI"),
        ("platform.openai.com", "OpenAI"),
        ("api.openai.com", "OpenAI"),
        ("anthropic", "Anthropic"),
        ("claude", "Anthropic"),
        ("console.anthropic.com", "Anthropic"),
        ("openrouter", "OpenRouter"),
        ("openrouter.ai", "OpenRouter"),
        ("deepseek", "DeepSeek"),
        ("platform.deepseek.com", "DeepSeek"),
        ("x.ai", "xAI"),
        ("grok", "xAI"),
        ("console.x.ai", "xAI"),
        ("cloudflare", "Cloudflare"),
        ("github", "GitHub"),
        ("github.com/settings/tokens", "GitHub"),
        ("vercel", "Vercel"),
        ("supabase", "Supabase"),
        ("minimax", "MiniMax"),
        ("ollama", "Ollama"),
        ("gemini", "Google AI"),
        ("google ai", "Google AI"),
        ("makersuite", "Google AI"),
        ("ai.google.dev", "Google AI"),
        ("aistudio.google.com", "Google AI"),
        ("vertex ai", "Google Cloud"),
        ("google cloud", "Google Cloud"),
        ("qwen", "阿里云百炼"),
        ("dashscope", "阿里云百炼"),
        ("bailian", "阿里云百炼"),
        ("tongyi", "阿里云百炼"),
        ("阿里云", "阿里云百炼"),
        ("火山方舟", "火山方舟"),
        ("ark.cn", "火山方舟"),
        ("doubao", "火山方舟"),
        ("volcengine", "火山引擎"),
        ("硅基流动", "SiliconFlow"),
        ("siliconflow", "SiliconFlow"),
        ("moonshot", "Moonshot AI"),
        ("kimi", "Moonshot AI"),
        ("modelscope", "ModelScope"),
        ("together.ai", "Together AI"),
        ("together", "Together AI"),
        ("groq", "Groq"),
        ("cohere", "Cohere"),
        ("mistral", "Mistral"),
        ("perplexity", "Perplexity"),
        ("replicate", "Replicate"),
        ("fal.ai", "fal"),
        ("huggingface", "Hugging Face"),
        ("hugging face", "Hugging Face"),
        ("hf.co", "Hugging Face"),
        ("腾讯云", "腾讯云"),
        ("hunyuan", "腾讯混元"),
        ("混元", "腾讯混元"),
        ("azure openai", "Azure OpenAI"),
        ("azure", "Azure"),
        ("aws", "AWS"),
        ("bedrock", "AWS Bedrock"),
        ("amazon bedrock", "AWS Bedrock"),
        ("百度", "百度智能云"),
        ("千帆", "百度千帆"),
        ("qianfan", "百度千帆"),
        ("智谱", "智谱 AI"),
        ("zhipu", "智谱 AI"),
        ("glm", "智谱 AI"),
        ("零一万物", "零一万物"),
        ("01.ai", "零一万物"),
        ("iflytek", "讯飞星火"),
        ("讯飞", "讯飞星火"),
        ("sparkdesk", "讯飞星火"),
        ("jina ai", "Jina AI"),
        ("jina", "Jina AI"),
        ("nvidia nim", "NVIDIA NIM"),
        ("nvidia", "NVIDIA"),
        ("sambanova", "SambaNova"),
        ("fireworks", "Fireworks AI"),
        ("cerebras", "Cerebras"),
        ("lepton", "Lepton AI"),
        ("modal", "Modal"),
    ];

    rules.iter().find_map(|(needle, provider)| {
        combined
            .contains(needle)
            .then(|| (*provider).to_string())
    })
}

fn handle_shortcut_capture(app: &AppHandle) {
    let snapshot = match collect_context_snapshot() {
        Ok(snapshot) => snapshot,
        Err(_) => {
            let _ = open_main_window(app);
            return;
        }
    };

    if snapshot.key_candidate && snapshot.provider_guess.is_some() {
        let store = app.state::<SharedStore>().inner().clone();
        let _ = auto_save_snapshot(app, &store, snapshot);
    } else {
        let _ = open_main_window(app);
    }
}

fn ensure_main_window(app: &AppHandle) -> Result<WebviewWindow, tauri::Error> {
    if let Some(window) = app.get_webview_window("main") {
        return Ok(window);
    }

    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("贝壳钥匙包")
        .inner_size(1440.0, 920.0)
        .min_inner_size(1180.0, 760.0)
        .center()
        .resizable(true)
        .build()
}

fn open_main_window(app: &AppHandle) -> Result<(), tauri::Error> {
    let window = ensure_main_window(app)?;
    window.show()?;
    window.unminimize()?;
    window.set_focus()?;
    Ok(())
}

fn schedule_main_window_reveal(app: AppHandle, delay_ms: u64) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(delay_ms));
        let _ = open_main_window(&app);
    });
}

fn setup_tray(app: &AppHandle) -> Result<(), tauri::Error> {
    let show_quick = MenuItemBuilder::with_id("show_quick", "快捷识别并打开主窗口").build(app)?;
    let show_main = MenuItemBuilder::with_id("show_main", "打开主窗口").build(app)?;
    let quit = MenuItemBuilder::with_id("quit", "退出").build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[&show_quick, &show_main, &quit])
        .build()?;

    TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event: MenuEvent| match event.id().as_ref() {
            "show_quick" => {
                handle_shortcut_capture(app);
            }
            "show_main" => {
                let _ = open_main_window(app);
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray: &TrayIcon, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = open_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

fn play_success_sound() {
    let _ = Command::new("afplay")
        .arg("/System/Library/Sounds/Glass.aiff")
        .spawn();
}

fn write_to_clipboard(value: &str) -> Result<(), VaultError> {
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| VaultError::Automation(error.to_string()))?;

    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(value.as_bytes())
            .map_err(|error| VaultError::Automation(error.to_string()))?;
    }

    let status = child
        .wait()
        .map_err(|error| VaultError::Automation(error.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(VaultError::Automation("pbcopy failed".into()))
    }
}

fn detect_kind(provider: &str) -> EntryKind {
    let lower = provider.to_lowercase();
    let model_providers = [
        "openai",
        "anthropic",
        "openrouter",
        "deepseek",
        "xai",
        "google ai",
        "google cloud",
        "moonshot",
        "groq",
        "mistral",
        "cohere",
        "智谱",
        "阿里云百炼",
        "火山方舟",
        "ollama",
        "siliconflow",
    ];

    if model_providers.iter().any(|needle| lower.contains(&needle.to_lowercase())) {
        EntryKind::Model
    } else {
        EntryKind::Service
    }
}
