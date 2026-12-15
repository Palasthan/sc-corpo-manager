use std::time::{Duration, Instant};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::diagnostics::{Diagnostics, ServerMetrics};

const BLUEPRINT_WISHLIST: &str = "wishlist_bp";

#[derive(Clone)]
pub struct Endpoint(Url);

impl Endpoint {
    pub fn parse(value: &str) -> Result<Self, String> {
        let url = Url::parse(value).map_err(|_| Self::invalid_url())?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !url.path().ends_with("/exec")
        {
            return Err(Self::invalid_url());
        }
        Ok(Self(url))
    }

    fn invalid_url() -> String {
        "Colle l’URL HTTPS /exec de ton déploiement Apps Script.".into()
    }

    pub fn probe(&self) -> Result<u32, String> {
        let response: ProbeResponse =
            self.request(&https_client()?, json!({ "action": "ping" }), 15)?;
        if response.code.as_deref() == Some("invalid_token") {
            return Err("Cette URL utilise encore le script OrgaBlueprint seul.".into());
        }
        match response.version {
            Some(version)
                if response.ok
                    && version >= 3
                    && response.app.as_deref() == Some("Corpo Manager API") =>
            {
                Ok(version)
            }
            _ => {
                Err("La connexion exige Corpo Manager API v3. Vérifie le déploiement /exec.".into())
            }
        }
    }

    fn request<T: DeserializeOwned>(
        &self,
        client: &Client,
        payload: Value,
        timeout: u64,
    ) -> Result<T, String> {
        let response = client
            .post(self.0.clone())
            .timeout(Duration::from_secs(timeout))
            .header(reqwest::header::CONTENT_TYPE, "text/plain")
            .body(payload.to_string())
            .send()
            .map_err(|_| {
                "Impossible de joindre Apps Script. Vérifie l’URL /exec et l’accès du déploiement."
                    .to_string()
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "Apps Script a renvoyé HTTP {}.",
                response.status().as_u16()
            ));
        }
        response.json().map_err(|_| {
            "Apps Script a renvoyé une réponse illisible. Vérifie l’accès au déploiement /exec."
                .into()
        })
    }
}

fn https_client() -> Result<Client, String> {
    Client::builder()
        .https_only(true)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            let source = attempt.previous().last().expect("A redirect has a source");
            if attempt.previous().len() < 6 && may_redirect(source, attempt.url(), attempt.status())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| "Impossible d’initialiser le client HTTPS.".to_string())
}

fn may_redirect(source: &Url, target: &Url, status: StatusCode) -> bool {
    target.scheme() == "https"
        && (source.origin() == target.origin()
            // Apps Script ContentService serves the result with a GET on this host.
            || (source.host_str() == Some("script.google.com")
                && target.host_str() == Some("script.googleusercontent.com")
                && target.port_or_known_default() == Some(443)
                && matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER)))
}

#[derive(Deserialize)]
struct ProbeResponse {
    #[serde(default)]
    ok: bool,
    code: Option<String>,
    app: Option<String>,
    version: Option<u32>,
}

pub struct Authenticated {
    client: Client,
    endpoint: Endpoint,
    token: String,
    diagnostics: Diagnostics,
}

impl Authenticated {
    pub fn new(endpoint: Endpoint, token: String) -> Result<Self, String> {
        Ok(Self {
            client: https_client()?,
            endpoint,
            token,
            diagnostics: Diagnostics::default(),
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }

    pub fn member(&self) -> Result<Member, ApiError> {
        let response = self.call(json!({ "action": "me" }))?;
        response
            .member
            .filter(|member| !member.id.is_empty())
            .ok_or_else(|| {
                ApiError::Backend(
                    "La réponse du déploiement ne contient aucun profil membre.".into(),
                )
            })
    }

    pub fn list(&self, table: &str) -> Result<Value, ApiError> {
        let mut body = json!({ "action": "list", "table": table });
        if table == "expenses" {
            body["expenseLedger"] = json!(true);
        }
        Ok(self.call(body)?.items)
    }

    pub fn list_many(
        &self,
        tables: &[&str],
    ) -> Result<std::collections::HashMap<String, Value>, ApiError> {
        let mut body = json!({ "action": "list_many", "tables": tables });
        if tables.contains(&"expenses") {
            body["expenseLedger"] = json!(true);
        }
        self.call(body)?.tables.ok_or_else(|| {
            ApiError::Backend("La réponse Apps Script ne contient aucune table.".into())
        })
    }

    // Use the server's merged row, including when a newer PC has already updated it.
    pub fn update_member_presence(
        &self,
        shard: &str,
        location: &str,
        presence_at: &str,
    ) -> Result<SavedPresence, ApiError> {
        let response = self.call(json!({
            "action": "member_presence",
            "shard": shard,
            "location": location,
            "presence_at": presence_at
        }))?;
        serde_json::from_value(response.item)
            .map_err(|_| ApiError::Backend("Réponse de présence invalide.".into()))
    }

    #[cfg(test)]
    pub fn update_member_status(&self, id: &str, status: MemberStatus) -> Result<Member, ApiError> {
        let response = self.call(json!({
            "action": "upsert",
            "table": "members",
            "id": id,
            "data": { "status": status },
        }))?;
        match serde_json::from_value::<Member>(response.item).ok() {
            Some(member) if member.id == id => Ok(member),
            _ => self.member(),
        }
    }

    pub fn upsert(&self, table: &str, id: Option<&str>, data: Value) -> Result<(), ApiError> {
        self.call(json!({ "action": "upsert", "table": table, "id": id, "data": data }))?;
        Ok(())
    }

    pub fn delete(&self, table: &str, id: &str) -> Result<(), ApiError> {
        self.call(json!({ "action": "del", "table": table, "id": id }))?;
        Ok(())
    }

    pub fn save_ship(
        &self,
        id: &str,
        data: Value,
        create_only: bool,
    ) -> Result<Option<crate::corporation::Ship>, ApiError> {
        Ok(self
            .save_item::<crate::corporation::Ship>("ships", id, data, create_only)?
            .filter(|ship| ship.id == id))
    }

    pub fn save_item<T: DeserializeOwned>(
        &self,
        table: &str,
        id: &str,
        data: Value,
        create_only: bool,
    ) -> Result<Option<T>, ApiError> {
        let response = self.call(json!({
            "action": "upsert", "table": table, "id": id, "data": data, "createOnly": create_only,
        }))?;
        Ok(serde_json::from_value(response.item).ok())
    }

    pub fn receive_expense_settlement(
        &self,
        from_id: &str,
        to_id: &str,
        amount: i64,
        revision: &str,
    ) -> Result<crate::expenses::Receipt, ApiError> {
        let response = self.call(json!({
            "action": "expense_receive", "from_id": from_id, "to_id": to_id,
            "amount": amount, "revision": revision,
        }))?;
        serde_json::from_value::<crate::expenses::Receipt>(response.item)
            .ok()
            .filter(|receipt| {
                receipt.from_id == from_id && receipt.to_id == to_id && receipt.amount == amount
            })
            .ok_or_else(|| {
                ApiError::Backend("Réponse incomplète après la confirmation du règlement.".into())
            })
    }

    pub fn update_refinery_status(
        &self,
        id: &str,
        status: crate::refinery_data::RefineryStatus,
    ) -> Result<Option<crate::refinery_data::RefineryJob>, ApiError> {
        let response = self
            .call(json!({"action": "refinery_status", "id": id, "status": status}))
            .map_err(|error| match error {
                ApiError::UnknownAction => ApiError::Backend(
                    "Publie le Code.gs à jour pour modifier le statut d’un dépôt de fonderie."
                        .into(),
                ),
                other => other,
            })?;
        serde_json::from_value(response.item)
            .map_err(|_| ApiError::Backend("Réponse de fonderie incomplète.".into()))
    }

    pub fn blueprints(&self) -> Result<Vec<SharedBlueprint>, ApiError> {
        self.call(json!({ "action": "blueprints_list" }))?
            .blueprints
            .ok_or_else(|| {
                ApiError::Backend(
                    "Le catalogue partagé est absent de la réponse Apps Script.".into(),
                )
            })
    }

    pub fn import_blueprints(&self, mut payload: Value) -> Result<BlueprintImportResult, ApiError> {
        payload["action"] = json!("blueprints_import");
        let response = self.call(payload)?;
        match (response.player, response.added, response.existing) {
            (Some(player), Some(added), Some(existing)) => Ok(BlueprintImportResult {
                player,
                added,
                existing,
                wishlist_removed: response.wishlist_removed.unwrap_or_default(),
            }),
            _ => Err(ApiError::Backend("Réponse incomplète après l’envoi des blueprints. Actualise le catalogue pour vérifier l’import.".into())),
        }
    }

    pub fn blueprint_wishlist(&self) -> Result<Vec<BlueprintWish>, ApiError> {
        serde_json::from_value(self.list(BLUEPRINT_WISHLIST)?)
            .map_err(|_| ApiError::Backend("Le classeur a renvoyé une wishlist illisible.".into()))
    }

    pub fn add_blueprint_wish(
        &self,
        blueprint_uuid: Uuid,
        name: &str,
        category: Option<&str>,
    ) -> Result<BlueprintWish, ApiError> {
        let response = self.call(json!({
            "action": "upsert", "table": BLUEPRINT_WISHLIST,
            "data": { "blueprint_uuid": blueprint_uuid, "name": name, "category": category },
        }))?;
        serde_json::from_value(response.item)
            .map_err(|_| ApiError::Backend("Le classeur a renvoyé un souhait illisible.".into()))
    }

    pub fn delete_blueprint_wish(&self, id: &str) -> Result<(), ApiError> {
        self.delete(BLUEPRINT_WISHLIST, id)
    }

    pub(crate) fn call(&self, mut body: Value) -> Result<ApiResponse, ApiError> {
        let action = body["action"].as_str().unwrap_or("Requête");
        let component_stock = body["table"] == crate::component_stock_data::TABLE;
        let label = body["table"]
            .as_str()
            .map_or_else(|| action.to_owned(), |table| format!("{action} · {table}"));
        body["token"] = json!(self.token);
        body["metrics"] = json!(true);
        let started = Instant::now();
        let result: Result<ApiResponse, String> = self.endpoint.request(&self.client, body, 30);
        self.diagnostics.request(
            label,
            started.elapsed(),
            result.as_ref().is_ok_and(|response| response.ok),
            result
                .as_ref()
                .ok()
                .and_then(|response| response.metrics.clone()),
        );
        let response = result.map_err(ApiError::Backend)?;
        if response.code.as_deref() == Some("invalid_token") {
            return Err(ApiError::InvalidToken);
        }
        if response.ok {
            return Ok(response);
        }
        if response
            .error
            .as_deref()
            .is_some_and(|error| error.starts_with("Action inconnue"))
        {
            return Err(ApiError::UnknownAction);
        }
        let message = match (response.code.as_deref(), response.error.as_deref()) {
            (Some("message_conflict"), _) => {
                "Le message a changé. Consulte la version actuelle avant de réessayer."
            }
            (Some("message_text"), _) => "Le message doit contenir entre 1 et 2 000 caractères.",
            (Some("operation_missing"), _) => "Cet événement n’est plus disponible.",
            (Some("busy"), _) => "Le classeur est occupé. Réessaie dans quelques secondes.",
            (None, Some("Non authentifié")) => {
                "Le déploiement utilise encore l’ancienne connexion. Publie l’API v3."
            }
            (Some("expense_changed"), _) => {
                "Les soldes ont changé. Vérifie les règlements actualisés."
            }
            (Some("expense_recipient"), _) => "Ton compte ne peut pas valider ce règlement.",
            (Some("stock_changed"), _) => {
                "Le lot a changé. Actualise le stock avant de le modifier."
            }
            (Some("component_stock_changed"), _) => {
                "Le composant a changé. Actualise le stock avant de le modifier."
            }
            (Some("component_stock_invalid"), _) => "Vérifie le composant et le lieu de stockage.",
            (None, Some("Table inconnue")) if component_stock => {
                "Le déploiement Apps Script doit être mis à jour pour afficher les composants."
            }
            (Some("stock_migration_required"), _) => {
                "Le stock doit être migré vers les quantités avec unité."
            }
            (Some("stock_client_outdated"), _) => {
                "Mets à jour Corpo Manager pour modifier le stock."
            }
            (Some("wishlist_invalid"), _) => {
                "Le nom, le type ou l’identifiant du blueprint est invalide."
            }
            (_, Some("Accès refusé")) => "Accès refusé.",
            _ => "Apps Script a refusé la requête. Vérifie le déploiement /exec.",
        };
        Err(ApiError::Backend(message.into()))
    }
}

#[derive(Deserialize)]
pub(crate) struct ApiResponse {
    #[serde(default)]
    ok: bool,
    code: Option<String>,
    error: Option<String>,
    member: Option<Member>,
    #[serde(default)]
    pub(crate) item: Value,
    #[serde(default)]
    pub(crate) conflict: bool,
    #[serde(rename = "removedId")]
    pub(crate) removed_id: Option<String>,
    #[serde(default)]
    pub(crate) results: Value,
    #[serde(default)]
    items: Value,
    tables: Option<std::collections::HashMap<String, Value>>,
    blueprints: Option<Vec<SharedBlueprint>>,
    player: Option<String>,
    added: Option<usize>,
    existing: Option<usize>,
    wishlist_removed: Option<usize>,
    metrics: Option<ServerMetrics>,
}

#[derive(Deserialize)]
pub struct BlueprintWish {
    pub id: String,
    pub blueprint_uuid: Uuid,
    pub name: String,
    pub category: String,
    pub owner_id: String,
    pub owner_name: String,
}

#[derive(Deserialize)]
pub struct SharedBlueprint {
    #[serde(default, deserialize_with = "cell_text")]
    pub category: String,
    #[serde(deserialize_with = "cell_text")]
    pub name: String,
    #[serde(default, deserialize_with = "cell_text")]
    pub count: String,
    #[serde(default, deserialize_with = "cell_text")]
    pub holders: String,
}

fn cell_text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(value) => value,
        Value::Null => String::new(),
        value => value.to_string(),
    })
}

pub struct BlueprintImportResult {
    pub player: String,
    pub added: usize,
    pub existing: usize,
    pub wishlist_removed: usize,
}

#[derive(Deserialize)]
pub struct SavedPresence {
    pub id: String,
    pub shard: String,
    pub location: String,
    pub presence_at: String,
}

#[derive(Clone, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub shard: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub presence_at: String,
    pub id: String,
    pub handle: String,
    pub display_name: String,
    #[serde(default)]
    pub rank: String,
    #[serde(default)]
    pub status: MemberStatus,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MemberStatus {
    #[default]
    Active,
    Away,
    Inactive,
}

pub enum ApiError {
    InvalidToken,
    UnknownAction,
    Backend(String),
}

impl ApiError {
    pub fn message(self) -> String {
        match self {
            Self::InvalidToken => "Ton jeton a été refusé. Saisis un jeton membre valide.".into(),
            Self::UnknownAction => "Cette action est inconnue du déploiement Apps Script.".into(),
            Self::Backend(message) => message,
        }
    }
}

pub fn valid_member_token(token: &str) -> bool {
    (32..=128).contains(&token.len())
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread::{self, JoinHandle},
        time::Instant,
    };

    use super::*;

    pub(crate) fn fixture(responses: Vec<Value>) -> (Authenticated, JoinHandle<Vec<Value>>) {
        fixture_with_timeout(responses, Duration::from_secs(5))
    }

    pub(crate) fn fixture_with_timeout(
        responses: Vec<Value>,
        timeout: Duration,
    ) -> (Authenticated, JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            responses.into_iter().map(|response| {
                let deadline = Instant::now() + timeout;
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                        Err(error) => panic!("The fixture did not receive the request: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /exec "));
                let mut length = None;
                let mut is_plain_text = false;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = Some(value.trim().parse().unwrap());
                    }
                    if lower.trim() == "content-type: text/plain" {
                        is_plain_text = true;
                    }
                }
                assert!(is_plain_text);
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["token"], "fixture-member-token");
                assert_eq!(body["metrics"], true);
                let response = response.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                body
            }).collect()
        });
        let api = Authenticated {
            client: Client::builder().no_proxy().build().unwrap(),
            endpoint: Endpoint(Url::parse(&format!("http://{address}/exec")).unwrap()),
            token: "fixture-member-token".into(),
            diagnostics: Diagnostics::default(),
        };
        (api, server)
    }

    #[test]
    fn redirects_follow_the_apps_script_response_without_replaying_a_token_cross_origin() {
        let source = Url::parse("https://script.google.com/macros/s/example/exec").unwrap();
        let content = Url::parse("https://script.googleusercontent.com/macros/echo").unwrap();
        let unrelated = Url::parse("https://example.test/exec").unwrap();
        let insecure = Url::parse("http://script.google.com/macros/s/example/exec").unwrap();
        assert!(may_redirect(&source, &content, StatusCode::FOUND));
        assert!(!may_redirect(
            &source,
            &content,
            StatusCode::TEMPORARY_REDIRECT
        ));
        assert!(!may_redirect(&source, &unrelated, StatusCode::FOUND));
        assert!(!may_redirect(&source, &insecure, StatusCode::FOUND));
    }

    #[test]
    fn presence_supports_legacy_profiles_and_actions() {
        let member: Member =
            serde_json::from_value(json!({"id":"m","handle":"Ada","display_name":"Ada"})).unwrap();
        assert!(
            member.shard.is_empty() && member.location.is_empty() && member.presence_at.is_empty()
        );
        let time = "2026-01-01T12:00:00Z";
        let (api, server) = fixture(vec![
            json!({"ok":true,"item":{"id":"m","shard":"pub_a","location":"Orison","presence_at":time}}),
            json!({"ok":false,"error":"Action inconnue."}),
        ]);
        assert_eq!(
            api.update_member_presence("", "Orison", time)
                .ok()
                .unwrap()
                .shard,
            "pub_a"
        );
        assert!(matches!(
            api.update_member_presence("", "Orison", time),
            Err(ApiError::UnknownAction)
        ));
        let posts = server.join().unwrap();
        assert_eq!(posts[0]["action"], "member_presence");
        assert_eq!(posts[0]["presence_at"], time);
        assert_eq!(posts[0]["location"], "Orison");
        assert_eq!(posts[0]["shard"], "");
    }

    #[test]
    fn changing_status_writes_only_the_members_status_and_returns_the_profile() {
        let (api, server) = fixture(vec![json!({
            "ok": true,
            "item": {
                "id": "pilot-1", "handle": "Ada", "display_name": "Ada", "status": "away"
            }
        })]);
        let saved = api
            .update_member_status("pilot-1", MemberStatus::Away)
            .ok()
            .unwrap();
        assert!(saved.status == MemberStatus::Away);
        let requests = server.join().unwrap();
        assert_eq!(requests[0]["action"], "upsert");
        assert_eq!(requests[0]["table"], "members");
        assert_eq!(requests[0]["id"], "pilot-1");
        assert_eq!(requests[0]["data"], json!({ "status": "away" }));
    }

    #[test]
    fn blueprint_import_sends_versioned_recipes_and_reads_updated_possessions() {
        let (api, server) = fixture(vec![
            json!({"ok":true,"player":"Ada","added":1,"existing":0,"wishlist_removed":1}),
            json!({"ok":true,"blueprints":[{"category":"Radar","name":"Surveyor","count":1,"holders":"Ada"}]}),
        ]);
        let recipes = json!([{ "name": "Surveyor", "category": "Radar" }]);
        let result = api
            .import_blueprints(json!({"version": 2, "blueprints": recipes}))
            .ok()
            .unwrap();
        assert_eq!(
            (result.player.as_str(), result.added, result.existing),
            ("Ada", 1, 0)
        );
        assert_eq!(result.wishlist_removed, 1);
        let rows = api.blueprints().ok().unwrap();
        assert_eq!(
            (
                rows[0].name.as_str(),
                rows[0].count.as_str(),
                rows[0].holders.as_str()
            ),
            ("Surveyor", "1", "Ada")
        );
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0],
            json!({
                "action": "blueprints_import", "token": "fixture-member-token", "metrics": true,
                "version": 2, "blueprints": recipes,
            })
        );
        assert_eq!(requests[1]["action"], "blueprints_list");
    }

    #[test]
    fn blueprint_wishlist_sends_the_recipe_and_uses_server_assigned_wish_ids() {
        let uuid = Uuid::parse_str("47f1994d-373b-4ade-b03e-c62f1eaa3538").unwrap();
        let wish = json!({
            "id": "wish-test", "blueprint_uuid": uuid, "name": "Surveyor", "category": "Radar",
            "owner_id": "pilot-1", "owner_name": "Ada",
        });
        let (api, server) = fixture(vec![
            json!({"ok": true, "items": []}),
            json!({"ok": true, "item": wish}),
            json!({"ok": true}),
        ]);
        assert!(api.blueprint_wishlist().ok().unwrap().is_empty());
        let added = api
            .add_blueprint_wish(uuid, "Surveyor", Some("Radar"))
            .ok()
            .unwrap();
        assert_eq!(
            (added.blueprint_uuid, added.owner_id.as_str()),
            (uuid, "pilot-1")
        );
        assert!(api.delete_blueprint_wish(&added.id).is_ok());
        let requests = server.join().unwrap();
        assert_eq!(requests[0]["action"], "list");
        assert!(
            requests
                .iter()
                .all(|request| request["table"] == "wishlist_bp")
        );
        assert_eq!(requests[1]["action"], "upsert");
        assert_eq!(
            requests[1]["data"],
            json!({ "blueprint_uuid": uuid, "name": "Surveyor", "category": "Radar" })
        );
        assert_eq!(requests[2]["action"], "del");
        assert_eq!(requests[2]["id"], "wish-test");
    }
}
