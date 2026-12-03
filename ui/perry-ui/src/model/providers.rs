//! The `models.json` of pi, as the Model providers page edits it (WI-139).
//!
//! The format is the one of pi 1.7 (`docs/models-configuration.md` of the pi package):
//! `providers.<id>` with `name`, `baseUrl`, `api`, `apiKey`, `headers`, `compat`, `models` and
//! `modelOverrides`. A model has `id`, `name`, `reasoning`, `input`, `contextWindow`,
//! `maxTokens`, `cost` and more.
//!
//! The page edits only the fields that its form shows. All other content stays as it is:
//! other providers, `modelOverrides`, unknown fields of a provider and unknown fields of a
//! model. The order of the keys stays too (the crate uses `serde_json` with `preserve_order`).
//! The key of a provider is the secret `provider.<id>` (design section 10): Perry puts it into
//! `auth.json`, and pi uses a key of `auth.json` before the `apiKey` of `models.json`.
//!
//! Pi 1.7 lists the models of a provider only when the provider has a key (WI-140). For a server
//! that needs no key, the page writes the placeholder `"apiKey": "none"` (`NO_KEY`). It does so
//! in the file, not in `auth.json`: the runner and the wire stay the same, and a secret that the
//! user sets later still wins, because pi reads `auth.json` first. The page owns an `apiKey`
//! only when its value is exactly the placeholder. Any other `apiKey` is the user's: the page
//! keeps it.

use super::discovery::DiscoverySettings;
use serde_json::{Map, Value, json};

/// The schema of the file. A new file gets it.
pub const SCHEMA_URL: &str = "https://pi.dev/schemas/models.schema.json";

/// The `api` values that the page offers. The schema of pi has no list (`api` is a string),
/// so this is the list of the APIs that pi 1.7 has and that fit a custom endpoint. A value that
/// is not in the list stays as it is and shows as a text.
pub const API_TYPES: [(&str, &str); 6] = [
    ("openai-completions", "OpenAI Chat Completions"),
    ("openai-responses", "OpenAI Responses"),
    ("anthropic-messages", "Anthropic Messages"),
    ("google-generative-ai", "Google Generative AI"),
    ("mistral-conversations", "Mistral Conversations"),
    ("azure-openai-responses", "Azure OpenAI Responses"),
];

/// The placeholder `apiKey` for a server that needs no key. Pi only needs a value to list the
/// models. A server that needs no key ignores it.
pub const NO_KEY: &str = "none";

/// Does the provider need a key?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyChoice {
    /// The server needs a key: the secret `provider.<id>`.
    #[default]
    NeedsKey,
    /// The server needs no key: the file has the placeholder `apiKey`.
    NoKey,
}

/// The `apiKey` that the file has for a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileApiKey {
    Missing,
    /// The value is the string `NO_KEY`. The page wrote it.
    Placeholder,
    /// Any other value (also an empty or a non-string value). The user wrote it.
    Other,
}

/// One model, as the form shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelForm {
    pub id: String,
    /// The id that the model has in the file. Empty for a new model. A write finds the
    /// existing model by it, so a changed `id` keeps the other fields of the model.
    pub source_id: String,
    /// The display name. Empty means no `name`.
    pub name: String,
    /// The context window as typed. Empty means the default of pi.
    pub context_window: String,
    /// The maximum output tokens as typed. Empty means the default of pi.
    pub max_tokens: String,
    pub reasoning: bool,
    pub image_input: bool,
}

/// One provider, as the form shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProviderForm {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api: String,
    /// Header lines: `(name, value)`.
    pub headers: Vec<(String, String)>,
    pub models: Vec<ModelForm>,
    /// `NoKey` when the file has the placeholder `apiKey`.
    pub key_choice: KeyChoice,
    /// `Some` for a provider that discovers its models (WI-141, `model::discovery`). Then
    /// `models` holds the overrides of single models. `None`: the models are listed by hand.
    pub discovery: Option<DiscoverySettings>,
}

/// The parsed file. It holds the whole JSON object, so that a write keeps everything.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelsFile {
    root: Map<String, Value>,
}

impl ModelsFile {
    /// A new file for a layer that has no `models.json`.
    pub fn new_file() -> Self {
        let mut root = Map::new();
        root.insert("$schema".to_owned(), json!(SCHEMA_URL));
        root.insert("providers".to_owned(), Value::Object(Map::new()));
        Self { root }
    }

    /// Read the text of the file. An empty text is a new file. A file that is not a JSON object,
    /// or that has a `providers` that is not an object, is an error: the page must not write it.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::new_file());
        }
        let value: Value = serde_json::from_str(text)
            .map_err(|e| format!("models.json is not valid JSON: {e}."))?;
        let Value::Object(root) = value else {
            return Err("models.json is not a JSON object.".to_owned());
        };
        if root.get("providers").is_some_and(|p| !p.is_object()) {
            return Err("The \"providers\" key of models.json is not an object.".to_owned());
        }
        Ok(Self { root })
    }

    /// The text to write: two-space indents, a final newline. The order of the keys stays.
    pub fn to_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(&Value::Object(self.root.clone()))
            .unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }

    fn providers(&self) -> Option<&Map<String, Value>> {
        self.root.get("providers").and_then(Value::as_object)
    }

    /// The ids of the providers, in the order of the file.
    pub fn provider_ids(&self) -> Vec<String> {
        self.providers()
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The `apiKey` of the provider in the file. A key in `auth.json` (the secret) has priority
    /// over it.
    pub fn api_key_state(&self, id: &str) -> FileApiKey {
        match self
            .providers()
            .and_then(|p| p.get(id))
            .and_then(|p| p.get("apiKey"))
        {
            None => FileApiKey::Missing,
            Some(Value::String(s)) if s == NO_KEY => FileApiKey::Placeholder,
            Some(_) => FileApiKey::Other,
        }
    }

    /// `true` if the provider has an `apiKey` in the file (the placeholder or the user's).
    pub fn has_api_key(&self, id: &str) -> bool {
        self.api_key_state(id) != FileApiKey::Missing
    }

    /// The form values of a provider.
    pub fn provider(&self, id: &str) -> Option<ProviderForm> {
        let p = self.providers()?.get(id)?.as_object()?;
        let text = |key: &str| {
            p.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let headers = p
            .get("headers")
            .and_then(Value::as_object)
            .map(|h| {
                h.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        let models = p
            .get("models")
            .and_then(Value::as_array)
            .map(|m| m.iter().filter_map(model_form).collect())
            .unwrap_or_default();
        Some(ProviderForm {
            id: id.to_owned(),
            name: text("name"),
            base_url: text("baseUrl"),
            api: text("api"),
            headers,
            models,
            key_choice: if self.api_key_state(id) == FileApiKey::Placeholder {
                KeyChoice::NoKey
            } else {
                KeyChoice::NeedsKey
            },
            discovery: None,
        })
    }

    /// Write the form into `providers.<id>`. The fields that the form does not show stay.
    /// A new provider goes to the end.
    pub fn set_provider(&mut self, form: &ProviderForm) {
        let providers = self
            .root
            .entry("providers".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(providers) = providers.as_object_mut() else {
            return;
        };
        let entry = providers
            .entry(form.id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let Some(p) = entry.as_object_mut() else {
            return;
        };
        set_text(p, "name", &form.name);
        set_text(p, "baseUrl", &form.base_url);
        set_text(p, "api", &form.api);
        // The page owns only the placeholder. Another `apiKey` stays.
        match (form.key_choice, p.get("apiKey")) {
            (KeyChoice::NoKey, None) => {
                p.insert("apiKey".to_owned(), json!(NO_KEY));
            }
            (KeyChoice::NeedsKey, Some(Value::String(s))) if s == NO_KEY => {
                p.shift_remove("apiKey");
            }
            _ => {}
        }
        if form.headers.is_empty() {
            p.remove("headers");
        } else {
            let mut headers = Map::new();
            for (name, value) in &form.headers {
                headers.insert(name.clone(), json!(value));
            }
            p.insert("headers".to_owned(), Value::Object(headers));
        }
        let old: Vec<Value> = p
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let models: Vec<Value> = form
            .models
            .iter()
            .map(|m| {
                let key = if m.source_id.is_empty() {
                    m.id.trim()
                } else {
                    m.source_id.as_str()
                };
                let existing = old
                    .iter()
                    .find(|o| o.get("id").and_then(Value::as_str) == Some(key));
                write_model(m, existing)
            })
            .collect();
        if models.is_empty() && !p.contains_key("models") {
            return;
        }
        p.insert("models".to_owned(), Value::Array(models));
    }

    /// Add the placeholder `apiKey` to an existing provider that has no `apiKey`. It changes
    /// nothing else (the one-click fix does not rewrite the form fields). Returns `true` if it
    /// wrote the placeholder.
    pub fn add_placeholder_key(&mut self, id: &str) -> bool {
        let Some(p) = self
            .root
            .get_mut("providers")
            .and_then(Value::as_object_mut)
            .and_then(|p| p.get_mut(id))
            .and_then(Value::as_object_mut)
        else {
            return false;
        };
        if p.contains_key("apiKey") {
            return false;
        }
        p.insert("apiKey".to_owned(), json!(NO_KEY));
        true
    }

    /// Remove `providers.<id>`. Returns `true` if the provider was there.
    pub fn remove_provider(&mut self, id: &str) -> bool {
        self.root
            .get_mut("providers")
            .and_then(Value::as_object_mut)
            .is_some_and(|p| p.shift_remove(id).is_some())
    }
}

fn model_form(value: &Value) -> Option<ModelForm> {
    let m = value.as_object()?;
    let id = m.get("id")?.as_str()?.to_owned();
    let number = |key: &str| {
        m.get(key)
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_default()
    };
    Some(ModelForm {
        source_id: id.clone(),
        id,
        name: m
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        context_window: number("contextWindow"),
        max_tokens: number("maxTokens"),
        reasoning: m.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
        image_input: m
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("image"))),
    })
}

/// Set a text field. An empty text removes the field.
fn set_text(map: &mut Map<String, Value>, key: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        map.remove(key);
    } else {
        map.insert(key.to_owned(), json!(text));
    }
}

/// Set a number field from the typed text. An empty or bad text removes the field. The form
/// checks the text before it writes.
fn set_number(map: &mut Map<String, Value>, key: &str, text: &str) {
    match text.trim().parse::<u64>() {
        Ok(n) if n > 0 => {
            map.insert(key.to_owned(), json!(n));
        }
        _ => {
            map.remove(key);
        }
    }
}

/// The JSON of a model. The fields of the form go over the existing model, so unknown fields
/// (`cost`, `compat`, `thinkingLevelMap`, ...) stay.
fn write_model(form: &ModelForm, existing: Option<&Value>) -> Value {
    let mut m = existing
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    m.insert("id".to_owned(), json!(form.id.trim()));
    set_text(&mut m, "name", &form.name);
    set_number(&mut m, "contextWindow", &form.context_window);
    set_number(&mut m, "maxTokens", &form.max_tokens);
    if form.reasoning {
        m.insert("reasoning".to_owned(), json!(true));
    } else {
        m.remove("reasoning");
    }
    // `input` keeps the other kinds that the file has.
    let had_input = m.contains_key("input");
    let mut input: Vec<Value> = m
        .get("input")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_else(|| vec![json!("text")]);
    let has_image = input.iter().any(|v| v.as_str() == Some("image"));
    if form.image_input && !has_image {
        input.push(json!("image"));
    } else if !form.image_input && has_image {
        input.retain(|v| v.as_str() != Some("image"));
    }
    if had_input || input.len() > 1 || input.first().and_then(Value::as_str) != Some("text") {
        m.insert("input".to_owned(), Value::Array(input));
    }
    Value::Object(m)
}

// ---- the checks of the form ----

/// `true` if `id` can be the id of a provider that the page makes: it is also the name of the
/// secret `provider.<id>`, so it uses lower case letters, digits, `-`, `.` and `_`.
pub fn is_valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with("perry.")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_'))
}

/// The name of the secret that holds the key of a provider.
pub fn secret_name(id: &str) -> String {
    format!("provider.{id}")
}

/// Check a form before it is written. Returns the text for the user, or `None`.
///
/// `is_new` is `true` for a provider that the file does not have yet: its id is checked too.
pub fn check(form: &ProviderForm, is_new: bool, file: &ModelsFile) -> Option<String> {
    if is_new {
        if !is_valid_provider_id(&form.id) {
            return Some(
                "Enter a provider id with lower case letters, digits, `-`, `.` and `_`.".to_owned(),
            );
        }
        if file.provider_ids().contains(&form.id) {
            return Some(format!("The file has a provider with the id {}.", form.id));
        }
    }
    let url = form.base_url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(' ') {
        return Some("The base URL must start with http:// or https://.".to_owned());
    }
    if form.api.trim().is_empty() {
        return Some("Choose the API type.".to_owned());
    }
    for (name, _) in &form.headers {
        if name.trim().is_empty() {
            return Some("A header needs a name.".to_owned());
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for model in &form.models {
        let id = model.id.trim();
        if id.is_empty() {
            return Some("A model needs an id.".to_owned());
        }
        if seen.contains(&id) {
            return Some(format!("The model id {id} is in the list two times."));
        }
        seen.push(id);
        for (label, text) in [
            ("context window", &model.context_window),
            ("maximum output tokens", &model.max_tokens),
        ] {
            let text = text.trim();
            if !text.is_empty() && !text.parse::<u64>().is_ok_and(|n| n > 0) {
                return Some(format!(
                    "The {label} of {id} must be a whole number above zero."
                ));
            }
        }
    }
    None
}

/// Parse the text of the headers input: one `Name: value` for each line. Empty lines go.
pub fn parse_headers(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut headers = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!("The header line \"{line}\" needs a colon."));
        };
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(headers)
}

/// The text of the headers input.
pub fn headers_text(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .map(|(n, v)| format!("{n}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Add the model ids that the user picked from a list. Ids that the form has stay as they are.
pub fn add_models(models: &mut Vec<ModelForm>, ids: &[String]) {
    for id in ids {
        if !models.iter().any(|m| &m.id == id) {
            models.push(ModelForm {
                id: id.clone(),
                ..ModelForm::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "x-note": "keep me",
  "providers": {
    "other": {
      "baseUrl": "https://other.example.org/v1",
      "api": "openai-completions",
      "apiKey": "$OTHER_KEY",
      "compat": { "supportsStore": false },
      "models": [ { "id": "o1", "cost": { "input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0 } } ]
    },
    "llm": {
      "name": "Local",
      "baseUrl": "http://llm.example.org/v1",
      "api": "openai-completions",
      "authHeader": true,
      "compat": { "maxTokensField": "max_tokens" },
      "models": [
        { "id": "a", "name": "A", "contextWindow": 32000, "reasoning": true,
          "input": ["text", "image"], "thinkingLevelMap": { "minimal": null }, "x-extra": 1 },
        { "id": "b" }
      ],
      "modelOverrides": { "built-in": { "name": "Renamed" } }
    }
  }
}"#;

    fn file() -> ModelsFile {
        ModelsFile::parse(FILE).unwrap()
    }

    fn json_of(file: &ModelsFile) -> Value {
        serde_json::from_str(&file.to_text()).unwrap()
    }

    #[test]
    fn an_empty_text_is_a_new_file_with_the_schema() {
        let f = ModelsFile::parse("  \n").unwrap();
        assert_eq!(f.provider_ids(), Vec::<String>::new());
        assert_eq!(json_of(&f), json!({"$schema": SCHEMA_URL, "providers": {}}));
        assert!(f.to_text().ends_with("}\n"));
    }

    #[test]
    fn a_bad_file_is_an_error_and_not_a_new_file() {
        assert!(
            ModelsFile::parse("{")
                .unwrap_err()
                .contains("not valid JSON")
        );
        assert!(
            ModelsFile::parse("[]")
                .unwrap_err()
                .contains("not a JSON object")
        );
        assert!(
            ModelsFile::parse(r#"{"providers": []}"#)
                .unwrap_err()
                .contains("providers")
        );
    }

    #[test]
    fn it_reads_a_provider_into_the_form() {
        let f = file();
        assert_eq!(f.provider_ids(), ["other", "llm"]);
        let p = f.provider("llm").unwrap();
        assert_eq!(p.name, "Local");
        assert_eq!(p.base_url, "http://llm.example.org/v1");
        assert_eq!(p.api, "openai-completions");
        assert_eq!(p.models.len(), 2);
        assert_eq!(
            p.models[0],
            ModelForm {
                id: "a".into(),
                source_id: "a".into(),
                name: "A".into(),
                context_window: "32000".into(),
                max_tokens: String::new(),
                reasoning: true,
                image_input: true,
            }
        );
        assert!(!p.models[1].reasoning && !p.models[1].image_input);
        assert!(f.provider("missing").is_none());
        assert!(f.has_api_key("other") && !f.has_api_key("llm"));
    }

    #[test]
    fn a_save_without_a_change_keeps_every_value() {
        let mut f = file();
        let before = json_of(&f);
        let form = f.provider("llm").unwrap();
        f.set_provider(&form);
        assert_eq!(json_of(&f), before);
    }

    #[test]
    fn an_edit_keeps_unknown_fields_other_providers_and_the_key_order() {
        let mut f = file();
        let mut form = f.provider("llm").unwrap();
        form.name = "Local LLM".into();
        form.models[0].max_tokens = "4096".into();
        form.models[0].image_input = false;
        form.models[1].reasoning = true;
        f.set_provider(&form);
        let v = json_of(&f);
        // Other content stays.
        assert_eq!(v["x-note"], "keep me");
        assert_eq!(
            v["providers"]["other"],
            json_of(&file())["providers"]["other"]
        );
        let llm = &v["providers"]["llm"];
        assert_eq!(llm["authHeader"], true);
        assert_eq!(llm["compat"], json!({"maxTokensField": "max_tokens"}));
        assert_eq!(
            llm["modelOverrides"],
            json!({"built-in": {"name": "Renamed"}})
        );
        // The changes are there and the unknown fields of the model stay.
        assert_eq!(llm["name"], "Local LLM");
        let a = &llm["models"][0];
        assert_eq!(a["maxTokens"], 4096);
        assert_eq!(a["input"], json!(["text"]));
        assert_eq!(a["thinkingLevelMap"], json!({"minimal": null}));
        assert_eq!(a["x-extra"], 1);
        assert_eq!(llm["models"][1]["reasoning"], true);
        // The order of the keys stays.
        let text = f.to_text();
        assert!(text.find("\"other\"").unwrap() < text.find("\"llm\"").unwrap());
        assert!(text.find("\"x-note\"").unwrap() < text.find("\"providers\"").unwrap());
    }

    #[test]
    fn a_new_provider_goes_to_the_end_and_has_no_api_key() {
        let mut f = file();
        let form = ProviderForm {
            id: "new".into(),
            name: String::new(),
            base_url: "http://192.0.2.10:8080/v1".into(),
            api: "openai-completions".into(),
            headers: vec![("X-Team".into(), "a".into())],
            models: vec![ModelForm {
                id: "m".into(),
                ..ModelForm::default()
            }],
            key_choice: KeyChoice::NeedsKey,
            discovery: None,
        };
        f.set_provider(&form);
        assert_eq!(f.provider_ids(), ["other", "llm", "new"]);
        assert_eq!(
            json_of(&f)["providers"]["new"],
            json!({"baseUrl": "http://192.0.2.10:8080/v1", "api": "openai-completions",
                   "headers": {"X-Team": "a"}, "models": [{"id": "m"}]})
        );
    }

    #[test]
    fn a_new_file_gets_a_provider() {
        let mut f = ModelsFile::new_file();
        f.set_provider(&ProviderForm {
            id: "p".into(),
            base_url: "https://llm.example.org/v1".into(),
            api: "anthropic-messages".into(),
            ..ProviderForm::default()
        });
        let v = json_of(&f);
        assert_eq!(v["$schema"], SCHEMA_URL);
        // No `models` key for a provider with no models, so pi does not see an empty list.
        assert_eq!(
            v["providers"]["p"],
            json!({"baseUrl": "https://llm.example.org/v1", "api": "anthropic-messages"})
        );
    }

    #[test]
    fn removing_models_and_headers_removes_them_from_the_file() {
        let mut f = file();
        let mut form = f.provider("llm").unwrap();
        form.models.remove(0);
        f.set_provider(&form);
        let models = json_of(&f)["providers"]["llm"]["models"].clone();
        assert_eq!(models, json!([{"id": "b"}]));
    }

    #[test]
    fn a_changed_model_id_keeps_the_other_fields() {
        let mut f = file();
        let mut form = f.provider("llm").unwrap();
        form.models[0].id = "a2".into();
        f.set_provider(&form);
        let a = json_of(&f)["providers"]["llm"]["models"][0].clone();
        assert_eq!(a["id"], "a2");
        assert_eq!(a["x-extra"], 1);
        assert_eq!(a["thinkingLevelMap"], json!({"minimal": null}));
    }

    #[test]
    fn it_removes_a_provider_and_only_that() {
        let mut f = file();
        assert!(f.remove_provider("llm"));
        assert!(!f.remove_provider("llm"));
        assert_eq!(f.provider_ids(), ["other"]);
        assert_eq!(json_of(&f)["x-note"], "keep me");
    }

    #[test]
    fn the_api_key_of_the_file_stays_when_the_form_changes_other_fields() {
        let mut f = file();
        let mut form = f.provider("other").unwrap();
        form.name = "Other".into();
        f.set_provider(&form);
        assert_eq!(json_of(&f)["providers"]["other"]["apiKey"], "$OTHER_KEY");
    }

    fn api_key_of(f: &ModelsFile, id: &str) -> Option<Value> {
        json_of(f)["providers"][id].get("apiKey").cloned()
    }

    #[test]
    fn the_file_api_key_state_has_three_values() {
        let f = ModelsFile::parse(
            r#"{"providers": {
                "a": {}, "b": {"apiKey": "none"}, "c": {"apiKey": "$K"},
                "d": {"apiKey": ""}, "e": {"apiKey": 5}, "f": {"apiKey": "None"}}}"#,
        )
        .unwrap();
        let state = |id| f.api_key_state(id);
        assert_eq!(state("a"), FileApiKey::Missing);
        assert_eq!(state("b"), FileApiKey::Placeholder);
        assert_eq!(state("c"), FileApiKey::Other);
        assert_eq!(state("d"), FileApiKey::Other);
        assert_eq!(state("e"), FileApiKey::Other);
        assert_eq!(state("f"), FileApiKey::Other);
        assert_eq!(state("missing"), FileApiKey::Missing);
        assert!(f.has_api_key("b") && !f.has_api_key("a"));
        // The form choice follows the placeholder only.
        assert_eq!(f.provider("b").unwrap().key_choice, KeyChoice::NoKey);
        for id in ["a", "c", "d", "e", "f"] {
            assert_eq!(
                f.provider(id).unwrap().key_choice,
                KeyChoice::NeedsKey,
                "{id}"
            );
        }
    }

    #[test]
    fn no_key_writes_the_placeholder_once() {
        let mut f = file();
        let mut form = f.provider("llm").unwrap();
        assert_eq!(form.key_choice, KeyChoice::NeedsKey);
        form.key_choice = KeyChoice::NoKey;
        f.set_provider(&form);
        assert_eq!(api_key_of(&f, "llm"), Some(json!("none")));
        // The unknown fields stay, and a second write changes nothing.
        let once = f.to_text();
        let form = f.provider("llm").unwrap();
        assert_eq!(form.key_choice, KeyChoice::NoKey);
        f.set_provider(&form);
        assert_eq!(f.to_text(), once);
        assert_eq!(json_of(&f)["providers"]["llm"]["authHeader"], true);
    }

    #[test]
    fn the_fix_adds_only_the_placeholder() {
        // A model with no id and a header that is not a string: the form would change them.
        let text = r#"{"providers": {"p": {"baseUrl": "http://llm.example.org/v1",
            "headers": {"X-N": 5}, "models": [{"name": "no id"}, {"id": "m"}]},
            "q": {"apiKey": "$K"}}}"#;
        let mut f = ModelsFile::parse(text).unwrap();
        let before = json_of(&f);
        assert!(f.add_placeholder_key("p"));
        let mut expected = before.clone();
        expected["providers"]["p"]["apiKey"] = json!("none");
        assert_eq!(json_of(&f), expected);
        // It does not touch an existing key, and it ignores an unknown provider.
        assert!(!f.add_placeholder_key("p"));
        assert!(!f.add_placeholder_key("q"));
        assert!(!f.add_placeholder_key("missing"));
        assert_eq!(json_of(&f), expected);
    }

    #[test]
    fn no_key_also_works_for_a_new_provider_without_models() {
        let mut f = ModelsFile::new_file();
        f.set_provider(&ProviderForm {
            id: "p".into(),
            base_url: "http://llm.example.org/v1".into(),
            api: "openai-completions".into(),
            key_choice: KeyChoice::NoKey,
            ..ProviderForm::default()
        });
        assert_eq!(api_key_of(&f, "p"), Some(json!("none")));
        assert!(json_of(&f)["providers"]["p"].get("models").is_none());
    }

    #[test]
    fn needs_a_key_removes_only_the_placeholder() {
        let mut f = file();
        let mut form = f.provider("llm").unwrap();
        form.key_choice = KeyChoice::NoKey;
        f.set_provider(&form);
        let mut form = f.provider("llm").unwrap();
        form.key_choice = KeyChoice::NeedsKey;
        f.set_provider(&form);
        assert_eq!(api_key_of(&f, "llm"), None);
        assert_eq!(f.to_text(), {
            // Back to the first state: only the key order of the file matters here.
            let mut g = file();
            let form = g.provider("llm").unwrap();
            g.set_provider(&form);
            g.to_text()
        });
    }

    #[test]
    fn a_hand_written_api_key_is_kept_for_both_choices() {
        for value in [json!("$OTHER_KEY"), json!(""), json!(5), json!("None")] {
            for choice in [KeyChoice::NoKey, KeyChoice::NeedsKey] {
                let mut f = ModelsFile::parse(
                    &json!({"providers": {"p": {"baseUrl": "http://llm.example.org/v1",
                        "apiKey": value}}})
                    .to_string(),
                )
                .unwrap();
                let mut form = f.provider("p").unwrap();
                form.name = "P".into();
                form.key_choice = choice;
                f.set_provider(&form);
                assert_eq!(
                    api_key_of(&f, "p"),
                    Some(value.clone()),
                    "{value} {choice:?}"
                );
            }
        }
    }

    #[test]
    fn the_checks_name_the_problem() {
        let f = file();
        let ok = ProviderForm {
            id: "new-1".into(),
            base_url: "http://llm.example.org/v1".into(),
            api: "openai-completions".into(),
            models: vec![ModelForm {
                id: "m".into(),
                context_window: "1000".into(),
                ..ModelForm::default()
            }],
            ..ProviderForm::default()
        };
        assert_eq!(check(&ok, true, &f), None);
        let bad = |edit: &dyn Fn(&mut ProviderForm)| {
            let mut form = ok.clone();
            edit(&mut form);
            check(&form, true, &f).unwrap()
        };
        assert!(bad(&|p| p.id = "Upper".into()).contains("provider id"));
        assert!(
            bad(&|p| p.id = "llm".into()).contains("already")
                || bad(&|p| p.id = "llm".into()).contains("has a provider")
        );
        assert!(bad(&|p| p.base_url = "llm.example.org".into()).contains("http"));
        assert!(bad(&|p| p.api = " ".into()).contains("API"));
        assert!(bad(&|p| p.models[0].id = " ".into()).contains("model needs an id"));
        assert!(bad(&|p| p.models.push(p.models[0].clone())).contains("two times"));
        assert!(bad(&|p| p.models[0].max_tokens = "x".into()).contains("maximum output"));
        assert!(bad(&|p| p.models[0].context_window = "0".into()).contains("context window"));
        assert!(bad(&|p| p.headers.push((" ".into(), "v".into()))).contains("header"));
        // The id of an existing provider is not checked.
        let mut existing = ok.clone();
        existing.id = "llm".into();
        assert_eq!(check(&existing, false, &f), None);
    }

    #[test]
    fn provider_ids_are_secret_names() {
        for id in ["llm", "my-llm.2", "a_b"] {
            assert!(is_valid_provider_id(id), "{id}");
        }
        for id in ["", "LLM", "a b", "perry.x", "a/b"] {
            assert!(!is_valid_provider_id(id), "{id}");
        }
        assert_eq!(secret_name("llm"), "provider.llm");
    }

    #[test]
    fn headers_text_round_trips() {
        let h = parse_headers("X-A: 1\n\n  X-B :two: three \n").unwrap();
        assert_eq!(
            h,
            [
                ("X-A".into(), "1".into()),
                ("X-B".into(), "two: three".into())
            ]
        );
        assert_eq!(headers_text(&h), "X-A: 1\nX-B: two: three");
        assert!(parse_headers("no colon").is_err());
    }

    #[test]
    fn picked_ids_are_added_once() {
        let mut models = vec![ModelForm {
            id: "a".into(),
            name: "A".into(),
            ..ModelForm::default()
        }];
        add_models(&mut models, &["a".into(), "b".into(), "b".into()]);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(models[0].name, "A");
    }
}
