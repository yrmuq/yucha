// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Native Linux D-Bus keyring lookups for Chromium v11 cookie decryption.
//! Avoids spawning external `kwallet-query` or `secret-tool` binaries that are
//! absent inside Flatpak sandboxes.

use std::{collections::HashMap, env, pin::Pin, time::Duration};
use tokio::time::timeout;
use zbus::{
    AsyncDrop as _, Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    connection::Builder, export::futures_core::Stream as _,
};

const DBUS_DEST: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_IFACE: &str = "org.freedesktop.DBus";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const KWALLET6: (&str, &str) = ("org.kde.kwalletd6", "/modules/kwalletd6");
const KWALLET5: (&str, &str) = ("org.kde.kwalletd5", "/modules/kwalletd5");
const KWALLET_IFACE: &str = "org.kde.KWallet";

const SECRETS_DEST: &str = "org.freedesktop.secrets";
const SECRETS_PATH: &str = "/org/freedesktop/secrets";
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_IFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_IFACE: &str = "org.freedesktop.Secret.Item";
const SESSION_IFACE: &str = "org.freedesktop.Secret.Session";
const PROMPT_IFACE: &str = "org.freedesktop.Secret.Prompt";

const QUICK_TIMEOUT: Duration = Duration::from_secs(2);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Copy)]
struct Target {
    labels: &'static [&'static str],
    apps: &'static [&'static str],
    env_override: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendOverride {
    Basic,
    Kwallet,
    SecretService,
}

fn target(browser: &str) -> Option<Target> {
    match browser {
        "chrome" => Some(Target {
            labels: &["Chrome"],
            apps: &["chrome"],
            env_override: "SWEET_COOKIE_CHROME_SAFE_STORAGE_PASSWORD",
        }),
        "chromium" => Some(Target {
            labels: &["Chromium"],
            apps: &["chromium"],
            env_override: "SWEET_COOKIE_CHROMIUM_SAFE_STORAGE_PASSWORD",
        }),
        "brave" => Some(Target {
            labels: &["Brave", "Chromium"],
            apps: &["brave", "chromium"],
            env_override: "SWEET_COOKIE_BRAVE_SAFE_STORAGE_PASSWORD",
        }),
        "edge" => Some(Target {
            labels: &["Chromium", "Microsoft Edge"],
            apps: &["msedge", "chromium"],
            env_override: "SWEET_COOKIE_EDGE_SAFE_STORAGE_PASSWORD",
        }),
        "vivaldi" => Some(Target {
            labels: &["Chrome", "Vivaldi", "Chromium"],
            apps: &["vivaldi", "chrome", "chromium"],
            env_override: "SWEET_COOKIE_VIVALDI_SAFE_STORAGE_PASSWORD",
        }),
        "opera" => Some(Target {
            labels: &["Chromium", "Opera", "Chrome"],
            apps: &["opera", "chromium", "chrome"],
            env_override: "SWEET_COOKIE_OPERA_SAFE_STORAGE_PASSWORD",
        }),
        _ => None,
    }
}

fn backend_override(raw: Option<&str>) -> Option<BackendOverride> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "basic" => Some(BackendOverride::Basic),
        "kwallet" | "kwallet5" | "kwallet6" => Some(BackendOverride::Kwallet),
        "gnome" | "secret" | "secrets" | "libsecret" => Some(BackendOverride::SecretService),
        _ => None,
    }
}

fn is_kde_env(xdg_current_desktop: Option<&str>, kde_full_session: bool) -> bool {
    kde_full_session
        || xdg_current_desktop.is_some_and(|v| {
            v.split(':').any(|p| {
                p.trim().eq_ignore_ascii_case("kde") || p.trim().eq_ignore_ascii_case("plasma")
            })
        })
}

fn kwallet_order(kde_version: Option<&str>) -> [(&'static str, &'static str); 2] {
    if kde_version.is_some_and(|v| v.trim() == "5") {
        [KWALLET5, KWALLET6]
    } else {
        [KWALLET6, KWALLET5]
    }
}

fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !candidate.is_empty() && !out.iter().any(|existing| existing == &candidate) {
        out.push(candidate);
    }
}

fn push_unique_path(out: &mut Vec<OwnedObjectPath>, path: OwnedObjectPath) {
    if !out.iter().any(|existing| existing == &path) {
        out.push(path);
    }
}

fn safe_storage_label_rank(label: &str, targets: &[&str]) -> Option<usize> {
    targets
        .iter()
        .position(|name| label.eq_ignore_ascii_case(&format!("{name} Safe Storage")))
}

fn is_control_label(label: &str) -> bool {
    label.to_ascii_lowercase().ends_with("safe storage control")
}

/// Read candidate Chromium safe-storage passwords from Linux desktop keyrings over D-Bus.
pub(super) async fn chromium_passwords(browser: &str) -> Vec<String> {
    let Some(target) = target(browser) else {
        return Vec::new();
    };
    if let Ok(value) = env::var(target.env_override) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_owned()];
        }
    }
    let override_mode = backend_override(env::var("SWEET_COOKIE_LINUX_KEYRING").ok().as_deref());
    if override_mode == Some(BackendOverride::Basic) {
        return Vec::new();
    }
    let Some(bus) = connect().await else {
        return Vec::new();
    };
    let kde_version = env::var("KDE_SESSION_VERSION").ok();
    let daemons = kwallet_order(kde_version.as_deref());
    let mut passwords = Vec::new();
    match override_mode {
        Some(BackendOverride::Basic) => return Vec::new(),
        Some(BackendOverride::Kwallet) => {
            try_kwallet(&bus, target, daemons, true, &mut passwords).await;
        }
        Some(BackendOverride::SecretService) => {
            read_secret_service(&bus, target, &mut passwords).await;
        }
        None => {
            let kde = is_kde_env(
                env::var("XDG_CURRENT_DESKTOP").ok().as_deref(),
                env::var_os("KDE_FULL_SESSION").is_some(),
            );
            if kde {
                let allow_activate = kde_version
                    .as_deref()
                    .is_some_and(|v| matches!(v.trim(), "5" | "6"));
                try_kwallet(&bus, target, daemons, allow_activate, &mut passwords).await;
                if passwords.is_empty() && name_has_owner(&bus, SECRETS_DEST).await {
                    read_secret_service(&bus, target, &mut passwords).await;
                }
            } else {
                read_secret_service(&bus, target, &mut passwords).await;
                if passwords.is_empty() {
                    try_kwallet(&bus, target, daemons, false, &mut passwords).await;
                }
            }
        }
    }
    passwords
}

async fn connect() -> Option<Connection> {
    let builder = Builder::session().method_timeout(PROMPT_TIMEOUT);
    timeout(QUICK_TIMEOUT, builder.build()).await.ok()?.ok()
}

async fn name_has_owner(bus: &Connection, name: &str) -> bool {
    let Ok(Ok(msg)) = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(DBUS_DEST),
            DBUS_PATH,
            Some(DBUS_IFACE),
            "NameHasOwner",
            &(name,),
        ),
    )
    .await
    else {
        return false;
    };
    msg.body().deserialize::<bool>().unwrap_or(false)
}

async fn try_kwallet(
    bus: &Connection,
    target: Target,
    daemons: [(&str, &str); 2],
    allow_activate_first: bool,
    out: &mut Vec<String>,
) {
    let mut tried_any = false;
    for (service, path) in daemons {
        if name_has_owner(bus, service).await {
            tried_any = true;
            read_kwallet(bus, service, path, target, out).await;
            if !out.is_empty() {
                return;
            }
        }
    }
    if !tried_any && allow_activate_first {
        let (service, path) = daemons[0];
        read_kwallet(bus, service, path, target, out).await;
    }
}

async fn read_kwallet(
    bus: &Connection,
    service: &str,
    path: &str,
    target: Target,
    out: &mut Vec<String>,
) {
    let Ok(Ok(enabled_msg)) = timeout(
        QUICK_TIMEOUT,
        bus.call_method(Some(service), path, Some(KWALLET_IFACE), "isEnabled", &()),
    )
    .await
    else {
        return;
    };
    if !enabled_msg.body().deserialize::<bool>().unwrap_or(false) {
        return;
    }
    let wallet = match timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(service),
            path,
            Some(KWALLET_IFACE),
            "networkWallet",
            &(),
        ),
    )
    .await
    {
        Ok(Ok(msg)) => msg
            .body()
            .deserialize::<String>()
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "kdewallet".to_owned()),
        _ => "kdewallet".to_owned(),
    };
    let app = crate::CHANNEL.display_name();
    let Ok(Ok(open_msg)) = timeout(
        PROMPT_TIMEOUT,
        bus.call_method(
            Some(service),
            path,
            Some(KWALLET_IFACE),
            "open",
            &(wallet.as_str(), 0i64, app),
        ),
    )
    .await
    else {
        return;
    };
    let Ok(handle) = open_msg.body().deserialize::<i32>() else {
        return;
    };
    if handle < 0 {
        return;
    }
    for label in target.labels {
        let folder = format!("{label} Keys");
        let entry = format!("{label} Safe Storage");
        let exists = timeout(
            QUICK_TIMEOUT,
            bus.call_method(
                Some(service),
                path,
                Some(KWALLET_IFACE),
                "hasEntry",
                &(handle, folder.as_str(), entry.as_str(), app),
            ),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|msg| msg.body().deserialize::<bool>().ok())
        .unwrap_or(false);
        if !exists {
            continue;
        }
        if let Ok(Ok(pw_msg)) = timeout(
            QUICK_TIMEOUT,
            bus.call_method(
                Some(service),
                path,
                Some(KWALLET_IFACE),
                "readPassword",
                &(handle, folder.as_str(), entry.as_str(), app),
            ),
        )
        .await
            && let Ok(pw) = pw_msg.body().deserialize::<String>()
        {
            push_unique(out, pw);
        }
    }
    // Release only our handle without forcing the user's wallet closed for other apps.
    let _ = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(service),
            path,
            Some(KWALLET_IFACE),
            "close",
            &(handle, false, app),
        ),
    )
    .await;
}

async fn read_secret_service(bus: &Connection, target: Target, out: &mut Vec<String>) {
    let Ok(Ok(session_msg)) = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            SECRETS_PATH,
            Some(SERVICE_IFACE),
            "OpenSession",
            &("plain", Variant::new("")),
        ),
    )
    .await
    else {
        return;
    };
    let Ok((_, session_path)) = session_msg
        .body()
        .deserialize::<(OwnedVariant, OwnedObjectPath)>()
    else {
        return;
    };

    let mut unlocked = Vec::new();
    let mut locked = Vec::new();
    for app in target.apps {
        search_items(bus, &[("application", *app)], &mut unlocked, &mut locked).await;
    }
    for label in target.labels {
        let service = format!("{label} Safe Storage");
        search_items(
            bus,
            &[("service", service.as_str()), ("account", *label)],
            &mut unlocked,
            &mut locked,
        )
        .await;
    }
    if unlocked.is_empty() && locked.is_empty() {
        search_items(
            bus,
            &[("xdg:schema", "chrome_libsecret_os_crypt_password_v2")],
            &mut unlocked,
            &mut locked,
        )
        .await;
    }
    if unlocked.is_empty() && locked.is_empty() {
        collect_default_collection_items(bus, &mut unlocked, &mut locked).await;
    }

    let mut prioritized = Vec::new();
    let mut fallback = Vec::new();
    let mut to_unlock = Vec::new();
    for path in unlocked {
        match item_label(bus, &path).await {
            Some(label) if is_control_label(&label) => (),
            Some(label) => {
                if let Some(rank) = safe_storage_label_rank(&label, target.labels) {
                    prioritized.push((rank, path));
                } else {
                    fallback.push(path);
                }
            }
            None => fallback.push(path),
        }
    }
    for path in locked {
        match item_label(bus, &path).await {
            Some(label) if is_control_label(&label) => (),
            Some(label) => {
                if let Some(rank) = safe_storage_label_rank(&label, target.labels) {
                    to_unlock.push((rank, path));
                }
            }
            None => to_unlock.push((target.labels.len(), path)),
        }
    }
    if prioritized.is_empty() && !to_unlock.is_empty() {
        to_unlock.sort_by_key(|(rank, _)| *rank);
        let paths: Vec<_> = to_unlock.into_iter().map(|(_, p)| p).collect();
        for path in unlock_objects(bus, paths).await {
            let rank = item_label(bus, &path)
                .await
                .and_then(|label| safe_storage_label_rank(&label, target.labels))
                .unwrap_or(target.labels.len());
            prioritized.push((rank, path));
        }
    }
    prioritized.sort_by_key(|(rank, _)| *rank);
    let mut items: Vec<_> = prioritized.into_iter().map(|(_, p)| p).collect();
    for path in fallback {
        push_unique_path(&mut items, path);
    }

    if !items.is_empty()
        && let Ok(Ok(secrets_msg)) = timeout(
            QUICK_TIMEOUT,
            bus.call_method(
                Some(SECRETS_DEST),
                SECRETS_PATH,
                Some(SERVICE_IFACE),
                "GetSecrets",
                &(&items, &session_path),
            ),
        )
        .await
        && let Ok(secrets) = secrets_msg
            .body()
            .deserialize::<HashMap<OwnedObjectPath, (OwnedObjectPath, Vec<u8>, Vec<u8>, String)>>()
    {
        for path in &items {
            if let Some((_, _, value, _)) = secrets.get(path)
                && let Ok(password) = String::from_utf8(value.clone())
            {
                push_unique(out, password);
            }
        }
    }

    let _ = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            session_path.as_str(),
            Some(SESSION_IFACE),
            "Close",
            &(),
        ),
    )
    .await;
}

async fn search_items(
    bus: &Connection,
    attrs: &[(&str, &str)],
    unlocked: &mut Vec<OwnedObjectPath>,
    locked: &mut Vec<OwnedObjectPath>,
) {
    let map: HashMap<&str, &str> = attrs.iter().copied().collect();
    let Ok(Ok(msg)) = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            SECRETS_PATH,
            Some(SERVICE_IFACE),
            "SearchItems",
            &(map,),
        ),
    )
    .await
    else {
        return;
    };
    let Ok((found_unlocked, found_locked)) = msg
        .body()
        .deserialize::<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>()
    else {
        return;
    };
    for path in found_unlocked {
        push_unique_path(unlocked, path);
    }
    for path in found_locked {
        push_unique_path(locked, path);
    }
}

async fn collect_default_collection_items(
    bus: &Connection,
    unlocked: &mut Vec<OwnedObjectPath>,
    locked: &mut Vec<OwnedObjectPath>,
) {
    let mut items =
        get_property::<Vec<OwnedObjectPath>>(bus, DEFAULT_COLLECTION, COLLECTION_IFACE, "Items")
            .await
            .unwrap_or_default();
    let is_locked = get_property::<bool>(bus, DEFAULT_COLLECTION, COLLECTION_IFACE, "Locked")
        .await
        .unwrap_or(false);
    if items.is_empty()
        && is_locked
        && let Ok(default_path) = OwnedObjectPath::try_from(DEFAULT_COLLECTION)
    {
        let _ = unlock_objects(bus, vec![default_path]).await;
        items = get_property::<Vec<OwnedObjectPath>>(
            bus,
            DEFAULT_COLLECTION,
            COLLECTION_IFACE,
            "Items",
        )
        .await
        .unwrap_or_default();
    }
    let now_locked = get_property::<bool>(bus, DEFAULT_COLLECTION, COLLECTION_IFACE, "Locked")
        .await
        .unwrap_or(false);
    let dest = if now_locked { locked } else { unlocked };
    for path in items {
        push_unique_path(dest, path);
    }
}

async fn item_label(bus: &Connection, path: &OwnedObjectPath) -> Option<String> {
    get_property::<String>(bus, path.as_str(), ITEM_IFACE, "Label").await
}

async fn get_property<T>(bus: &Connection, path: &str, iface: &str, prop: &str) -> Option<T>
where
    T: TryFrom<OwnedVariant>,
{
    let msg = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            path,
            Some(PROPS_IFACE),
            "Get",
            &(iface, prop),
        ),
    )
    .await
    .ok()?
    .ok()?;
    let variant = msg.body().deserialize::<OwnedVariant>().ok()?;
    T::try_from(variant).ok()
}

async fn unlock_objects(bus: &Connection, objects: Vec<OwnedObjectPath>) -> Vec<OwnedObjectPath> {
    let Ok(Ok(msg)) = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            SECRETS_PATH,
            Some(SERVICE_IFACE),
            "Unlock",
            &(objects,),
        ),
    )
    .await
    else {
        return Vec::new();
    };
    let Ok((mut unlocked, prompt)) = msg
        .body()
        .deserialize::<(Vec<OwnedObjectPath>, OwnedObjectPath)>()
    else {
        return Vec::new();
    };
    if prompt.as_str() == "/" {
        return unlocked;
    }
    if let Some(prompt_unlocked) = run_prompt(bus, &prompt).await {
        for path in prompt_unlocked {
            push_unique_path(&mut unlocked, path);
        }
    }
    unlocked
}

async fn run_prompt(bus: &Connection, prompt: &OwnedObjectPath) -> Option<Vec<OwnedObjectPath>> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(PROMPT_IFACE)
        .member("Completed")
        .path(prompt.as_str())
        .build()
        .ok()?;
    let mut stream = MessageStream::for_match_rule(rule, bus, None).await.ok()?;
    let call = timeout(
        QUICK_TIMEOUT,
        bus.call_method(
            Some(SECRETS_DEST),
            prompt.as_str(),
            Some(PROMPT_IFACE),
            "Prompt",
            &("",),
        ),
    )
    .await;
    if !matches!(call, Ok(Ok(_))) {
        let _ = stream.async_drop().await;
        return None;
    }
    let received = timeout(PROMPT_TIMEOUT, async {
        while let Some(item) = std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await
        {
            if let Ok(msg) = item
                && let Ok((dismissed, result)) = msg.body().deserialize::<(bool, OwnedVariant)>()
            {
                return (!dismissed)
                    .then(|| Vec::<OwnedObjectPath>::try_from(result).ok())
                    .flatten();
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let _ = stream.async_drop().await;
    received
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_chromium_browser_to_linux_keyring_candidates() {
        for key in ["chrome", "chromium", "brave", "edge", "vivaldi", "opera"] {
            let info = target(key).expect("expected target");
            assert!(!info.labels.is_empty());
            assert!(!info.apps.is_empty());
        }
        assert!(target("firefox").is_none());
        assert_eq!(target("edge").unwrap().labels[0], "Chromium");
        assert_eq!(target("vivaldi").unwrap().labels[0], "Chrome");
        assert_eq!(target("opera").unwrap().labels[0], "Chromium");
    }

    #[test]
    fn detects_kde_and_orders_kwallet_daemons_by_session_version() {
        assert!(is_kde_env(Some("KDE"), false));
        assert!(is_kde_env(Some("ubuntu:Plasma"), false));
        assert!(is_kde_env(None, true));
        assert!(!is_kde_env(Some("GNOME"), false));
        assert_eq!(kwallet_order(Some("5")), [KWALLET5, KWALLET6]);
        assert_eq!(kwallet_order(Some("6")), [KWALLET6, KWALLET5]);
        assert_eq!(kwallet_order(None), [KWALLET6, KWALLET5]);
    }

    #[test]
    fn filters_chromium_control_items_and_ranks_safe_storage_labels() {
        let targets = target("vivaldi").unwrap().labels;
        assert!(is_control_label("Chrome Safe Storage Control"));
        assert!(is_control_label("Brave Safe Storage Control"));
        assert!(!is_control_label("Chrome Safe Storage"));
        assert_eq!(
            safe_storage_label_rank("Chrome Safe Storage", targets),
            Some(0)
        );
        assert_eq!(
            safe_storage_label_rank("Vivaldi Safe Storage", targets),
            Some(1)
        );
        assert_eq!(
            safe_storage_label_rank("Chromium Safe Storage", targets),
            Some(2)
        );
        assert_eq!(safe_storage_label_rank("Other Secret", targets), None);
    }

    #[test]
    fn parses_keyring_override_names() {
        assert_eq!(
            backend_override(Some("basic")),
            Some(BackendOverride::Basic)
        );
        assert_eq!(
            backend_override(Some("KWALLET6")),
            Some(BackendOverride::Kwallet)
        );
        assert_eq!(
            backend_override(Some("gnome")),
            Some(BackendOverride::SecretService)
        );
        assert_eq!(backend_override(Some("")), None);
        assert_eq!(backend_override(None), None);
    }
}
