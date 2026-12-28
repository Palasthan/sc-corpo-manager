use std::{collections::HashMap, time::Duration};

use reqwest::{
    Method, StatusCode, Url,
    blocking::Client,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone)]
pub struct Endpoint(Url);

impl Endpoint {
    pub fn parse(value: &str) -> Result<Self, String> {
        let trimmed = value.trim().trim_end_matches('/');
        let url = Url::parse(trimmed).map_err(|_| Self::invalid_url())?;
        let allowed_scheme = url.scheme() == "https"
            || (cfg!(debug_assertions)
                && url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost")));
        if !allowed_scheme
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Self::invalid_url());
        }
        Ok(Self(url))
    }

    fn invalid_url() -> String {
        "Saisis l’URL HTTPS du serveur Corpo Manager (ex. https://corpo-manager-api.exemple.workers.dev).".into()
    }

    fn url_for(&self, path_and_query: &str) -> Result<Url, ApiError> {
        let base = self.0.as_str().trim_end_matches('/');
        Url::parse(&format!("{base}{path_and_query}"))
            .map_err(|_| ApiError::Backend("URL de requête API invalide.".into()))
    }

    pub fn probe(&self) -> Result<u32, String> {
        let client = http_client(self.0.scheme() == "https")?;
        let url = self.url_for("/v1/health").map_err(ApiError::message)?;
        let response = client
            .get(url)
            .timeout(Duration::from_secs(15))
            .header(ACCEPT, "application/json")
            .send()
            .map_err(|_| {
                "Impossible de joindre le serveur Corpo Manager. Vérifie l’URL et ta connexion."
                    .to_string()
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "Le serveur a renvoyé HTTP {}.",
                response.status().as_u16()
            ));
        }
        let body: ProbeResponse = response.json().map_err(|_| {
            "Le serveur a renvoyé une réponse illisible sur /v1/health.".to_string()
        })?;
        match body.version {
            Some(version)
                if body.ok && version >= 4 && body.app.as_deref() == Some("Corpo Manager API") =>
            {
                Ok(version)
            }
            _ => Err(
                "Ce serveur n’expose pas Corpo Manager API v4. Vérifie l’URL du backend.".into(),
            ),
        }
    }
}

fn http_client(https_only: bool) -> Result<Client, String> {
    Client::builder()
        .https_only(https_only)
        .referer(false)
        .redirect(Policy::custom(move |attempt| {
            let source = attempt.previous().last().expect("A redirect has a source");
            if attempt.previous().len() < 4 && may_redirect(source, attempt.url(), attempt.status())
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| "Impossible d’initialiser le client HTTP.".to_string())
}

fn may_redirect(source: &Url, target: &Url, status: StatusCode) -> bool {
    target.scheme() == "https"
        && source.origin() == target.origin()
        && matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        )
}

fn resource_path(table: &str) -> Result<&'static str, ApiError> {
    match table {
        "members" => Ok("/v1/members?presence=v2"),
        "ships" => Ok("/v1/ships"),
        "operations" => Ok("/v1/operations"),
        "participants" => Ok("/v1/participants"),
        "expenses" => Ok("/v1/expenses"),
        "refinery" => Ok("/v1/refinery"),
        "stock" => Ok("/v1/stock"),
        "salvage" => Ok("/v1/salvage"),
        "reputations" => Ok("/v1/reputations"),
        "wishlist_bp" => Ok("/v1/blueprints/wishlist"),
        "component_stock" => Ok("/v1/component-stock"),
        _ => Err(ApiError::Backend(format!("Table inconnue : {table}."))),
    }
}

#[derive(Deserialize)]
struct ProbeResponse {
    #[serde(default)]
    ok: bool,
    app: Option<String>,
    version: Option<u32>,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: Option<ErrorDetail>,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: Option<String>,
    message: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct PlayerAlertReport {
    #[serde(skip)]
    pub kind: corpo_core::presence::PlayerAlert,
    pub request_id: String,
    pub occurred_at: String,
    pub telemetry: bool,
}

impl PlayerAlertReport {
    pub fn event_type(&self) -> &'static str {
        use corpo_core::presence::PlayerAlert;
        match self.kind {
            PlayerAlert::Incapacitation => "incapacitation",
            PlayerAlert::Death => "death",
        }
    }
}

pub struct Authenticated {
    client: Client,
    endpoint: Endpoint,
    token: String,
}

impl Authenticated {
    pub fn new(endpoint: Endpoint, token: String) -> Result<Self, String> {
        let https_only = endpoint.0.scheme() == "https";
        Ok(Self {
            client: http_client(https_only)?,
            endpoint,
            token,
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn member(&self) -> Result<Member, ApiError> {
        let member: Member = self.request_json(Method::GET, "/v1/me", None)?;
        if member.id.is_empty() {
            return Err(ApiError::Backend(
                "La réponse du serveur ne contient aucun profil membre.".into(),
            ));
        }
        Ok(member)
    }

    pub fn list(&self, table: &str) -> Result<Value, ApiError> {
        self.request_json(Method::GET, resource_path(table)?, None)
    }

    pub fn list_many(&self, tables: &[&str]) -> Result<HashMap<String, Value>, ApiError> {
        let mut query = format!("/v1/bootstrap?resources={}", tables.join(","));
        if tables.contains(&"members") {
            query.push_str("&presence=v2");
        }
        self.request_json(Method::GET, &query, None)
    }

    pub(crate) fn report_player_alert(
        &self,
        report: &PlayerAlertReport,
        timeout: Duration,
    ) -> Result<(), ApiError> {
        let (code, raw) = self.send_with_timeout(
            Method::POST,
            &format!("/v1/{}", report.event_type()),
            Some(json!(report)),
            timeout,
        )?;
        if code.is_success() {
            Ok(())
        } else {
            Err(map_http_error(code, &raw))
        }
    }

    pub fn update_member_presence(
        &self,
        snapshot: &corpo_core::presence::PresenceSnapshot,
    ) -> Result<SavedPresence, ApiError> {
        self.request_json(
            Method::PUT,
            "/v1/presence/v2",
            Some(presence_payload(snapshot)),
        )
    }

    #[cfg(test)]
    pub fn update_member_status(&self, status: MemberStatus) -> Result<Member, ApiError> {
        self.request_json(
            Method::PATCH,
            "/v1/members/me",
            Some(json!({ "status": status })),
        )
    }

    pub fn create_ship(
        &self,
        id: &str,
        mut data: Value,
    ) -> Result<crate::corporation::Ship, ApiError> {
        if let Some(obj) = data.as_object_mut() {
            obj.insert("id".into(), json!(id));
        }
        self.request_json(Method::POST, "/v1/ships", Some(data))
    }

    pub fn patch_ship(&self, id: &str, data: Value) -> Result<crate::corporation::Ship, ApiError> {
        self.request_json(Method::PATCH, &format!("/v1/ships/{id}"), Some(data))
    }

    pub fn delete_ship(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/ships/{id}"), None)
    }

    pub fn create_operation(
        &self,
        id: &str,
        invitees: &[String],
        data: Value,
    ) -> Result<Value, ApiError> {
        self.request_json(
            Method::POST,
            "/v1/operations",
            Some(json!({ "id": id, "invitees": invitees, "data": data })),
        )
    }

    pub fn patch_operation(&self, id: &str, data: Value) -> Result<Value, ApiError> {
        self.request_json(Method::PATCH, &format!("/v1/operations/{id}"), Some(data))
    }

    pub fn delete_operation(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/operations/{id}"), None)
    }

    pub fn change_participation(
        &self,
        operation_id: &str,
        member_id: &str,
        expected: Option<crate::corporation::ParticipationStatus>,
        status: Option<crate::corporation::ParticipationStatus>,
    ) -> Result<ParticipationResponse, ApiError> {
        let base_path = format!("/v1/operations/{operation_id}/participants/{member_id}");
        let (method, path, body) = match status {
            Some(status) => (
                Method::PUT,
                base_path,
                Some(json!({ "status": status, "expected": expected })),
            ),
            None => {
                let path = match expected {
                    Some(exp) => {
                        let value = serde_json::to_value(exp)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default();
                        format!("{base_path}?expected={value}")
                    }
                    None => format!("{base_path}?expected=null"),
                };
                (Method::DELETE, path, None)
            }
        };
        let (status_code, raw) = self.send_raw(method, &path, body)?;
        if status_code.is_success() || status_code == StatusCode::CONFLICT {
            serde_json::from_slice(&raw)
                .map_err(|_| ApiError::Backend("Réponse de participation invalide.".into()))
        } else {
            Err(map_http_error(status_code, &raw))
        }
    }

    pub fn message_counts(&self, ids: &[String]) -> Result<HashMap<String, usize>, ApiError> {
        let path = format!("/v1/operations/message-counts?ids={}", ids.join(","));
        self.request_json(Method::GET, &path, None)
    }

    pub fn list_messages<T: DeserializeOwned>(
        &self,
        operation_id: &str,
        from: Option<&str>,
        older: bool,
    ) -> Result<T, ApiError> {
        let mut params = Vec::new();
        if let Some(from) = from {
            params.push(format!("from={from}"));
        }
        if older {
            params.push("older=true".into());
        }
        let suffix = if params.is_empty() {
            String::new()
        } else {
            format!("?{}", params.join("&"))
        };
        self.request_json(
            Method::GET,
            &format!("/v1/operations/{operation_id}/messages{suffix}"),
            None,
        )
    }

    pub fn send_message<T: DeserializeOwned>(
        &self,
        operation_id: &str,
        id: &str,
        text: &str,
        from: Option<&str>,
        older: bool,
    ) -> Result<T, ApiError> {
        self.request_json(
            Method::POST,
            &format!("/v1/operations/{operation_id}/messages"),
            Some(json!({ "id": id, "text": text, "from": from, "older": older })),
        )
    }

    pub fn edit_message<T: DeserializeOwned>(
        &self,
        operation_id: &str,
        message_id: &str,
        revision: u64,
        text: &str,
        from: Option<&str>,
        older: bool,
    ) -> Result<T, ApiError> {
        self.request_json(
            Method::PATCH,
            &format!("/v1/operations/{operation_id}/messages/{message_id}"),
            Some(json!({ "text": text, "revision": revision, "from": from, "older": older })),
        )
    }

    pub fn delete_message<T: DeserializeOwned>(
        &self,
        operation_id: &str,
        message_id: &str,
        revision: u64,
        from: Option<&str>,
        older: bool,
    ) -> Result<T, ApiError> {
        let mut params = vec![format!("revision={revision}")];
        if let Some(from) = from {
            params.push(format!("from={from}"));
        }
        if older {
            params.push("older=true".into());
        }
        self.request_json(
            Method::DELETE,
            &format!(
                "/v1/operations/{operation_id}/messages/{message_id}?{}",
                params.join("&")
            ),
            None,
        )
    }

    pub fn create_expense(
        &self,
        id: &str,
        mut data: Value,
    ) -> Result<crate::expenses::Expense, ApiError> {
        if let Some(obj) = data.as_object_mut() {
            obj.insert("id".into(), json!(id));
        }
        self.request_json(Method::POST, "/v1/expenses", Some(data))
    }

    pub fn delete_expense(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/expenses/{id}"), None)
    }

    pub fn receive_expense_settlement(
        &self,
        from_id: &str,
        to_id: &str,
        amount: i64,
        revision: &str,
    ) -> Result<crate::expenses::Receipt, ApiError> {
        let receipt: crate::expenses::Receipt = self.request_json(
            Method::POST,
            "/v1/expenses/receipts",
            Some(json!({
                "from_id": from_id,
                "to_id": to_id,
                "amount": amount,
                "revision": revision,
            })),
        )?;
        if receipt.from_id == from_id && receipt.to_id == to_id && receipt.amount == amount {
            Ok(receipt)
        } else {
            Err(ApiError::Backend(
                "Réponse incomplète après la confirmation du règlement.".into(),
            ))
        }
    }

    pub fn create_refinery(
        &self,
        id: &str,
        mut data: Value,
    ) -> Result<crate::refinery_data::RefineryJob, ApiError> {
        if let Some(obj) = data.as_object_mut() {
            obj.insert("id".into(), json!(id));
        }
        self.request_json(Method::POST, "/v1/refinery", Some(data))
    }

    pub fn update_refinery_status(
        &self,
        id: &str,
        status: crate::refinery_data::RefineryStatus,
    ) -> Result<Option<crate::refinery_data::RefineryJob>, ApiError> {
        let (code, raw) = self.send_raw(
            Method::PATCH,
            &format!("/v1/refinery/{id}/status"),
            Some(json!({ "status": status })),
        )?;
        if code == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !code.is_success() {
            return Err(map_http_error(code, &raw));
        }
        serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| ApiError::Backend("Réponse de fonderie incomplète.".into()))
    }

    pub fn delete_refinery(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/refinery/{id}"), None)
    }

    pub fn deposit_stock_many(&self, deposits: Value) -> Result<Value, ApiError> {
        let response: Value = self.request_json(
            Method::POST,
            "/v1/stock/deposits",
            Some(json!({ "deposits": deposits })),
        )?;
        response
            .get("results")
            .cloned()
            .ok_or_else(|| ApiError::Backend("Confirmation du dépôt absente ou incomplète.".into()))
    }

    pub fn edit_stock<T: DeserializeOwned>(
        &self,
        id: &str,
        expected_deposit: &str,
        data: Value,
    ) -> Result<T, ApiError> {
        self.request_json(
            Method::PATCH,
            &format!("/v1/stock/{id}"),
            Some(json!({ "expectedDeposit": expected_deposit, "data": data })),
        )
    }

    pub fn move_stock<T: DeserializeOwned>(
        &self,
        ids: &[String],
        location: &str,
    ) -> Result<T, ApiError> {
        self.request_json(
            Method::POST,
            "/v1/stock/move",
            Some(json!({ "ids": ids, "location": location })),
        )
    }

    pub fn delete_stock(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/stock/{id}"), None)
    }

    pub fn deposit_component_stock(&self, deposits: Value) -> Result<Value, ApiError> {
        let response: Value = self.request_json(
            Method::POST,
            "/v1/component-stock/deposits",
            Some(json!({ "deposits": deposits })),
        )?;
        response.get("results").cloned().ok_or_else(|| {
            ApiError::Backend(
                "Le serveur a renvoyé une réponse incomplète pour les composants.".into(),
            )
        })
    }

    pub fn edit_component_stock(
        &self,
        id: &str,
        expected_revision: u64,
        data: Value,
    ) -> Result<Value, ApiError> {
        self.request_json(
            Method::PATCH,
            &format!("/v1/component-stock/{id}"),
            Some(json!({ "expectedRevision": expected_revision, "data": data })),
        )
    }

    pub fn delete_component_stock(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> Result<Option<String>, ApiError> {
        let response: RemovedResponse = self.request_json(
            Method::DELETE,
            &format!("/v1/component-stock/{id}?expectedRevision={expected_revision}"),
            None,
        )?;
        Ok(response.removed_id)
    }

    pub fn create_salvage(
        &self,
        id: &str,
        mut data: Value,
    ) -> Result<crate::salvage_data::SalvageSession, ApiError> {
        if let Some(obj) = data.as_object_mut() {
            obj.insert("id".into(), json!(id));
        }
        self.request_json(Method::POST, "/v1/salvage", Some(data))
    }

    pub fn patch_salvage(
        &self,
        id: &str,
        data: Value,
    ) -> Result<Option<crate::salvage_data::SalvageSession>, ApiError> {
        let (code, raw) = self.send_raw(Method::PATCH, &format!("/v1/salvage/{id}"), Some(data))?;
        if code == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !code.is_success() {
            return Err(map_http_error(code, &raw));
        }
        serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|_| ApiError::Backend("Réponse de salvage incomplète.".into()))
    }

    pub fn close_salvage(
        &self,
        id: &str,
        revision: &str,
        seller_id: &str,
    ) -> Result<crate::salvage_data::SalvageSession, ApiError> {
        self.request_json(
            Method::POST,
            &format!("/v1/salvage/{id}/close"),
            Some(json!({ "revision": revision, "sellerId": seller_id })),
        )
    }

    pub fn delete_salvage(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(Method::DELETE, &format!("/v1/salvage/{id}"), None)
    }

    pub fn blueprints(&self) -> Result<Vec<SharedBlueprint>, ApiError> {
        self.request_json(Method::GET, "/v1/blueprints", None)
    }

    pub fn import_blueprints(&self, payload: Value) -> Result<BlueprintImportResult, ApiError> {
        self.request_json(Method::POST, "/v1/blueprints/import", Some(payload))
    }

    pub fn blueprint_wishlist(&self) -> Result<Vec<BlueprintWish>, ApiError> {
        self.request_json(Method::GET, "/v1/blueprints/wishlist", None)
    }

    pub fn add_blueprint_wish(
        &self,
        blueprint_uuid: Uuid,
        name: &str,
        category: Option<&str>,
    ) -> Result<BlueprintWish, ApiError> {
        self.request_json(
            Method::POST,
            "/v1/blueprints/wishlist",
            Some(json!({ "blueprint_uuid": blueprint_uuid, "name": name, "category": category })),
        )
    }

    pub fn delete_blueprint_wish(&self, id: &str) -> Result<(), ApiError> {
        self.request_empty(
            Method::DELETE,
            &format!("/v1/blueprints/wishlist/{id}"),
            None,
        )
    }

    pub fn notification_types(&self) -> Result<Vec<NotificationTypeDef>, ApiError> {
        let response: NotificationTypesResponse =
            self.request_json(Method::GET, "/v1/notifications/types", None)?;
        Ok(response.types)
    }

    pub fn request_client_update(&self) -> Result<ModerationNotifyResponse, ApiError> {
        self.request_json(Method::POST, "/v1/moderation/client-update", None)
    }

    pub fn send_moderation_notification(
        &self,
        request: &ModerationNotifyRequest,
    ) -> Result<ModerationNotifyResponse, ApiError> {
        let mut body = serde_json::Map::new();
        body.insert("title".into(), json!(request.title));
        body.insert("body".into(), json!(request.body));
        if let Some(color) = &request.color {
            body.insert("color".into(), json!(color));
        }
        if let Some(icon) = &request.icon {
            body.insert("icon".into(), json!(icon));
        }
        match &request.sound {
            Some(sound_name) => {
                body.insert("sound".into(), json!(sound_name));
            }
            None => {
                body.insert("sound".into(), json!(false));
            }
        }
        if let Some(member_ids) = &request.member_ids {
            body.insert("member_ids".into(), json!(member_ids));
        }
        self.request_json(
            Method::POST,
            "/v1/moderation/notify",
            Some(Value::Object(body)),
        )
    }

    pub fn set_member_role(&self, member_id: &str, role: MemberRole) -> Result<Member, ApiError> {
        self.request_json(
            Method::PATCH,
            &format!("/v1/members/{member_id}/role"),
            Some(json!({ "role": role })),
        )
    }

    pub fn create_member(
        &self,
        handle: &str,
        display_name: Option<&str>,
    ) -> Result<CreatedMemberResponse, ApiError> {
        let mut body = serde_json::Map::new();
        body.insert("handle".into(), json!(handle));
        if let Some(name) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("display_name".into(), json!(name));
        }
        self.request_json(
            Method::POST,
            "/v1/moderation/members",
            Some(Value::Object(body)),
        )
    }

    pub fn ws_ticket(&self) -> Result<String, ApiError> {
        let response: WsTicketResponse = self.request_json(Method::POST, "/v1/ws-ticket", None)?;
        if response.ticket.is_empty() {
            return Err(ApiError::Backend("Ticket WebSocket manquant.".into()));
        }
        Ok(response.ticket)
    }

    pub fn ws_url(&self, ticket: &str) -> Result<Url, ApiError> {
        let mut url = self
            .endpoint
            .url_for(&format!("/v1/ws?ticket={ticket}&presence=v2"))?;
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" => "ws",
            _ => return Err(ApiError::Backend("Schéma WebSocket invalide.".into())),
        };
        url.set_scheme(scheme)
            .map_err(|_| ApiError::Backend("URL WebSocket invalide.".into()))?;
        Ok(url)
    }

    pub(crate) fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        let (code, raw) = self.send_raw(method, path, body)?;
        if !code.is_success() {
            return Err(map_http_error(code, &raw));
        }
        serde_json::from_slice(&raw).map_err(|_| {
            ApiError::Backend("Le serveur a renvoyé une réponse JSON illisible.".into())
        })
    }

    fn request_empty(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(), ApiError> {
        let (code, raw) = self.send_raw(method, path, body)?;
        if !code.is_success() {
            return Err(map_http_error(code, &raw));
        }
        Ok(())
    }

    fn send_raw(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Vec<u8>), ApiError> {
        self.send_with_timeout(method, path, body, Duration::from_secs(30))
    }

    fn send_with_timeout(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<(StatusCode, Vec<u8>), ApiError> {
        let url = self.endpoint.url_for(path)?;
        let mut req = self
            .client
            .request(method, url)
            .timeout(timeout)
            .header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(ACCEPT, "application/json");
        if let Some(payload) = body {
            req = req
                .header(CONTENT_TYPE, "application/json")
                .body(payload.to_string());
        }
        let response = req.send().map_err(|_| {
            ApiError::Backend(
                "Impossible de joindre le serveur Corpo Manager. Vérifie ta connexion.".into(),
            )
        })?;
        let status = response.status();
        let bytes = response
            .bytes()
            .map_err(|_| ApiError::Backend("Lecture de la réponse serveur interrompue.".into()))?;
        Ok((status, bytes.to_vec()))
    }
}

fn map_http_error(status: StatusCode, raw: &[u8]) -> ApiError {
    if status == StatusCode::UNAUTHORIZED {
        return ApiError::InvalidToken;
    }
    let detail = serde_json::from_slice::<ErrorEnvelope>(raw)
        .ok()
        .and_then(|env| env.error);
    let code = detail.as_ref().and_then(|d| d.code.as_deref());
    let server_msg = detail.as_ref().and_then(|d| d.message.as_deref());

    if code == Some("invalid_token") {
        return ApiError::InvalidToken;
    }
    if status == StatusCode::NOT_FOUND && code == Some("not_found") {
        return ApiError::UnknownAction;
    }

    let message = match code {
        Some("message_conflict") => {
            "Le message a changé. Consulte la version actuelle avant de réessayer."
        }
        Some("message_text") => "Le message doit contenir entre 1 et 2 000 caractères.",
        Some("operation_missing") => "Cet événement n’est plus disponible.",
        Some("expense_changed") => "Les soldes ont changé. Vérifie les règlements actualisés.",
        Some("expense_recipient") => "Ton compte ne peut pas valider ce règlement.",
        Some("stock_changed") => "Le lot a changé. Actualise le stock avant de le modifier.",
        Some("component_stock_changed") => {
            "Le composant a changé. Actualise le stock avant de le modifier."
        }
        Some("component_stock_invalid") => "Vérifie le composant et le lieu de stockage.",
        Some("wishlist_invalid") => "Le nom, le type ou l’identifiant du blueprint est invalide.",
        Some("forbidden") => "Accès refusé.",
        _ => {
            if let Some(msg) = server_msg.filter(|m| !m.is_empty()) {
                return ApiError::Backend(msg.to_owned());
            }
            return ApiError::Backend(format!(
                "Le serveur a refusé la requête (HTTP {}).",
                status.as_u16()
            ));
        }
    };
    ApiError::Backend(message.into())
}

#[derive(Deserialize)]
pub struct ParticipationResponse {
    #[serde(default)]
    pub conflict: bool,
    pub item: Option<crate::corporation::Participant>,
}

#[derive(Deserialize)]
struct RemovedResponse {
    #[serde(rename = "removedId")]
    removed_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NotificationTypeDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub default_enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct NotificationTypesResponse {
    types: Vec<NotificationTypeDef>,
}

#[derive(Deserialize)]
struct WsTicketResponse {
    ticket: String,
}

#[derive(Clone, Deserialize)]
pub struct NotificationEvent {
    #[serde(default)]
    pub check_for_update: bool,
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub badge: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default = "default_true")]
    pub sound: bool,
    #[serde(default)]
    pub sound_name: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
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
    #[serde(default)]
    pub holder_ids: Option<Vec<String>>,
}

impl SharedBlueprint {
    pub fn held_by(&self, id: &str, handle: &str) -> bool {
        match &self.holder_ids {
            Some(ids) => ids.iter().any(|holder| holder == id),
            // Compatibility with Workers deployed before migration 7 only.
            None => self
                .holders
                .split(',')
                .any(|h| h.trim().eq_ignore_ascii_case(handle)),
        }
    }
}

fn cell_text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(value) => value,
        Value::Null => String::new(),
        value => value.to_string(),
    })
}

#[derive(Deserialize)]
pub struct BlueprintImportResult {
    pub player: String,
    pub added: usize,
    pub existing: usize,
    #[serde(default)]
    pub wishlist_removed: usize,
}

pub(crate) fn presence_payload(snapshot: &corpo_core::presence::PresenceSnapshot) -> Value {
    json!({
        "shard": snapshot.shard,
        "system_name": snapshot.position.system_name,
        "parent_name": snapshot.position.parent_name,
        "location_name": snapshot.position.location_name,
        "presence_at": snapshot.updated_at,
        "telemetry": snapshot.telemetry,
    })
}

#[derive(Deserialize)]
pub struct SavedPresence {
    #[serde(default)]
    pub telemetry: bool,
    pub id: String,
    #[serde(default)]
    pub location: String,
    pub shard: String,
    #[serde(flatten)]
    pub position: corpo_core::presence::Position,
    pub presence_at: String,
}

#[derive(Clone)]
pub struct ModerationNotifyRequest {
    pub title: String,
    pub body: String,
    pub color: Option<String>,
    pub icon: Option<String>,
    /// `None` mutes the notification; `Some(name)` selects a sound name (e.g. `"03-balise"`).
    pub sound: Option<String>,
    /// `None` broadcasts to the whole corporation; `Some(ids)` targets specific members.
    pub member_ids: Option<Vec<String>>,
}

#[derive(Clone, Deserialize)]
pub struct ModerationNotifyResponse {
    #[allow(dead_code)]
    pub ok: bool,
    #[allow(dead_code)]
    pub id: String,
    #[serde(default)]
    pub delivered: usize,
}

#[derive(Clone, Deserialize)]
pub struct CreatedMemberResponse {
    pub member: Member,
    pub token: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MemberRole {
    #[default]
    Member,
    Moderator,
    Admin,
}

impl MemberRole {
    pub fn can_moderate(self) -> bool {
        matches!(self, Self::Moderator | Self::Admin)
    }

    pub fn is_admin(self) -> bool {
        matches!(self, Self::Admin)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Admin => "Admin",
            Self::Moderator => "Modérateur",
            Self::Member => "Membre",
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub telemetry: bool,
    #[serde(default)]
    pub shard: String,
    #[serde(default)]
    pub location: String,
    #[serde(flatten)]
    pub position: corpo_core::presence::Position,
    #[serde(default)]
    pub presence_at: String,
    pub id: String,
    pub handle: String,
    pub display_name: String,
    #[serde(default)]
    pub role: MemberRole,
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
            Self::UnknownAction => {
                "Cette fonctionnalité n’est pas disponible sur ce serveur.".into()
            }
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

    #[derive(Debug, PartialEq)]
    pub(crate) struct RecordedRequest {
        pub(crate) method: String,
        pub(crate) path: String,
        pub(crate) body: Value,
    }

    pub(crate) struct MockResponse {
        pub(crate) status: u16,
        pub(crate) body: Option<Value>,
    }

    impl MockResponse {
        pub(crate) fn ok(body: Value) -> Self {
            Self {
                status: 200,
                body: Some(body),
            }
        }

        pub(crate) fn status(status: u16, body: Value) -> Self {
            Self {
                status,
                body: Some(body),
            }
        }

        pub(crate) fn empty(status: u16) -> Self {
            Self { status, body: None }
        }
    }

    impl From<Value> for MockResponse {
        fn from(body: Value) -> Self {
            Self::ok(body)
        }
    }

    pub(crate) fn fixture<R: Into<MockResponse>>(
        responses: Vec<R>,
    ) -> (Authenticated, JoinHandle<Vec<RecordedRequest>>) {
        fixture_with_timeout(responses, Duration::from_secs(5))
    }

    pub(crate) fn fixture_with_timeout<R: Into<MockResponse>>(
        responses: Vec<R>,
        timeout: Duration,
    ) -> (Authenticated, JoinHandle<Vec<RecordedRequest>>) {
        let count = responses.len();
        let mut responses = responses
            .into_iter()
            .map(Into::into)
            .collect::<Vec<MockResponse>>()
            .into_iter();
        fixture_by_path(count, timeout, move |_| responses.next().unwrap())
    }

    pub(crate) fn fixture_by_path(
        count: usize,
        timeout: Duration,
        mut respond: impl FnMut(&str) -> MockResponse + Send + 'static,
    ) -> (Authenticated, JoinHandle<Vec<RecordedRequest>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            (0..count)
                .map(|_| {
                    let deadline = Instant::now() + timeout;
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error)
                                if error.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < deadline =>
                            {
                                thread::sleep(Duration::from_millis(5))
                            }
                            Err(error) => {
                                panic!("The fixture did not receive the request: {error}")
                            }
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut reader = BufReader::new(&mut stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let mut parts = line.split_whitespace();
                    let method = parts.next().unwrap().to_owned();
                    let path = parts.next().unwrap().to_owned();
                    let mut length = 0usize;
                    let mut auth_ok = false;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                        let lower = line.to_ascii_lowercase();
                        if let Some(value) = lower.strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap();
                        }
                        if line.trim() == "authorization: Bearer fixture-member-token"
                            || line.trim() == "Authorization: Bearer fixture-member-token"
                        {
                            auth_ok = true;
                        }
                    }
                    assert!(auth_ok, "Missing Bearer auth header on {method} {path}");
                    let body = if length > 0 {
                        let mut bytes = vec![0; length];
                        reader.read_exact(&mut bytes).unwrap();
                        serde_json::from_slice(&bytes).unwrap()
                    } else {
                        Value::Null
                    };
                    let response = respond(&path);
                    let reason = StatusCode::from_u16(response.status)
                        .ok()
                        .and_then(|s| s.canonical_reason())
                        .unwrap_or("OK");
                    let payload = response
                        .body
                        .map(|mut v| {
                            if let (Some(results), Some(deposits)) = (
                                v.get_mut("results").and_then(Value::as_array_mut),
                                body.get("deposits").and_then(Value::as_array),
                            ) {
                                for (res, dep) in results.iter_mut().zip(deposits) {
                                    if res.get("requestId").and_then(Value::as_str)
                                        == Some("__echo__")
                                        && let Some(id) = dep.get("requestId").cloned()
                                    {
                                        res["requestId"] = id;
                                    }
                                }
                            }
                            v.to_string()
                        })
                        .unwrap_or_default();
                    write!(
                        stream,
                        "HTTP/1.1 {} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        response.status,
                        payload.len()
                    )
                    .unwrap();
                    RecordedRequest { method, path, body }
                })
                .collect()
        });
        let api = Authenticated {
            client: Client::builder().no_proxy().build().unwrap(),
            endpoint: Endpoint(Url::parse(&format!("http://{address}")).unwrap()),
            token: "fixture-member-token".into(),
        };
        (api, server)
    }

    #[test]
    fn endpoint_accepts_clean_https_urls_and_rejects_cross_origin_redirects() {
        assert!(Endpoint::parse("https://corpo-manager-api.example.workers.dev").is_ok());
        assert!(Endpoint::parse("https://corpo-manager-api.example.workers.dev/").is_ok());
        assert!(Endpoint::parse("https://user@corpo.example").is_err());
        assert!(Endpoint::parse("https://corpo.example?foo=1").is_err());

        let source = Url::parse("https://corpo-manager-api.example.workers.dev/v1/me").unwrap();
        let same = Url::parse("https://corpo-manager-api.example.workers.dev/v1/other").unwrap();
        let other = Url::parse("https://attacker.example/v1/me").unwrap();
        let insecure = Url::parse("http://corpo-manager-api.example.workers.dev/v1/me").unwrap();
        assert!(may_redirect(&source, &same, StatusCode::FOUND));
        assert!(!may_redirect(&source, &other, StatusCode::FOUND));
        assert!(!may_redirect(&source, &insecure, StatusCode::FOUND));
    }

    #[test]
    fn presence_supports_legacy_profiles_and_rest_put() {
        let member: Member =
            serde_json::from_value(json!({"id":"m","handle":"Ada","display_name":"Ada"})).unwrap();
        assert!(
            member.shard.is_empty() && member.location.is_empty() && member.presence_at.is_empty()
        );
        let time = "2026-01-01T12:00:00Z";
        let position = corpo_core::presence::Position {
            system_name: "Stanton".into(),
            parent_name: "Crusader".into(),
            location_name: "Orison".into(),
        };
        let (api, server) = fixture(vec![
            MockResponse::ok(
                json!({"id":"m","shard":"pub_a","location_name":"Orison","parent_name":"Crusader","system_name":"Stanton","presence_at":time}),
            ),
            MockResponse::status(
                404,
                json!({"error":{"code":"not_found","message":"Route introuvable."}}),
            ),
        ]);
        let snapshot = corpo_core::presence::PresenceSnapshot {
            telemetry: true,
            position,
            updated_at: time.into(),
            ..Default::default()
        };
        assert_eq!(
            api.update_member_presence(&snapshot).ok().unwrap().shard,
            "pub_a"
        );
        assert!(matches!(
            api.update_member_presence(&snapshot),
            Err(ApiError::UnknownAction)
        ));
        let calls = server.join().unwrap();
        assert_eq!(calls[0].method, "PUT");
        assert_eq!(calls[0].path, "/v1/presence/v2");
        assert_eq!(calls[0].body["presence_at"], time);
        assert_eq!(calls[0].body["telemetry"], true);
        assert_eq!(calls[0].body["location_name"], "Orison");
        assert_eq!(calls[0].body["parent_name"], "Crusader");
        assert!(calls[0].body.get("location_id").is_none());
        assert!(calls[0].body.get("system_id").is_none());
        assert_eq!(calls[0].body["system_name"], "Stanton");
        assert!(calls[0].body.get("location").is_none());
        assert_eq!(calls[0].body["shard"], "");
    }

    #[test]
    fn admin_update_broadcast_uses_the_moderation_route() {
        let (api, server) = fixture(vec![json!({"ok":true,"id":"test","delivered":3})]);
        assert_eq!(api.request_client_update().ok().unwrap().delivered, 3);
        let requests = server.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/moderation/client-update");
    }

    #[test]
    fn changing_status_patches_own_member_profile() {
        let (api, server) = fixture(vec![json!({
            "id": "pilot-1", "handle": "Ada", "display_name": "Ada", "status": "away"
        })]);
        let saved = api.update_member_status(MemberStatus::Away).ok().unwrap();
        assert!(saved.status == MemberStatus::Away);
        let requests = server.join().unwrap();
        assert_eq!(requests[0].method, "PATCH");
        assert_eq!(requests[0].path, "/v1/members/me");
        assert_eq!(requests[0].body, json!({ "status": "away" }));
    }

    #[test]
    fn blueprint_import_sends_versioned_recipes_and_reads_updated_possessions() {
        let (api, server) = fixture(vec![
            json!({"player":"Ada","added":1,"existing":0,"wishlist_removed":1}),
            json!([{"category":"Radar","name":"Surveyor","count":1,"holders":"Ada"}]),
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
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/blueprints/import");
        assert_eq!(
            requests[0].body,
            json!({ "version": 2, "blueprints": recipes })
        );
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].path, "/v1/blueprints");
    }

    #[test]
    fn blueprint_wishlist_uses_rest_endpoints() {
        let uuid = Uuid::parse_str("47f1994d-373b-4ade-b03e-c62f1eaa3538").unwrap();
        let wish = json!({
            "id": "wish-test", "blueprint_uuid": uuid, "name": "Surveyor", "category": "Radar",
            "owner_id": "pilot-1", "owner_name": "Ada",
        });
        let (api, server) = fixture(vec![
            MockResponse::ok(json!([])),
            MockResponse::status(201, wish),
            MockResponse::empty(204),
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
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/v1/blueprints/wishlist");
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].path, "/v1/blueprints/wishlist");
        assert_eq!(
            requests[1].body,
            json!({ "blueprint_uuid": uuid, "name": "Surveyor", "category": "Radar" })
        );
        assert_eq!(requests[2].method, "DELETE");
        assert_eq!(requests[2].path, "/v1/blueprints/wishlist/wish-test");
    }
}
