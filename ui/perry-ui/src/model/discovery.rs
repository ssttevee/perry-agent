//! `perry-providers.json`: the providers that discover their models (WI-141).
//!
//! A custom OpenAI-compatible endpoint lists its models. Pi has no such option in `models.json`,
//! so the Perry pi extension reads this file and registers the providers (design section 10).
//! The file is a Perry file, not a pi file: pi never reads it, so no pi schema applies and a
//! change of pi cannot break it. The format:
//!
//! ```json
//! { "providers": { "<id>": {
//!     "name": "...", "baseUrl": "...", "api": "openai-completions", "headers": {},
//!     "key": "none",                      // only for a server that needs no key
//!     "defaults": { "contextWindow": 128000, "maxTokens": 16384, "reasoning": false, "imageInput": false },
//!     "include": ["*"], "exclude": ["*embed*"],
//!     "overrides": { "<model id>": { "name": "...", "contextWindow": 1, "maxTokens": 1,
//!                                    "reasoning": true, "imageInput": true } } } } }
//! ```
//!
//! The key is never in the file: it is the secret `provider.<id>`, as for `models.json`.
//! Like `ModelsFile`, `DiscoveryFile` keeps all content that its form does not show (unknown
//! fields, other providers, the order of the keys).

use super::providers::{KeyChoice, ModelForm, ProviderForm};
use serde_json::{Map, Value, json};

/// The ids that are clearly not chat models. A new provider starts with these patterns.
pub const DEFAULT_EXCLUDE: [&str; 9] = [
    "*embed*",
    "*tts*",
    "*whisper*",
    "*dall-e*",
    "*moderation*",
    "*image*",
    "*realtime*",
    "*audio*",
    "*transcribe*",
];

/// The default list of WI-141. Older files hold it, and the extension still counts it as the
/// default (the extension then uses `DEFAULT_EXCLUDE`).
const OLD_DEFAULT_EXCLUDE: [&str; 5] =
    ["*embed*", "*tts*", "*whisper*", "*dall-e*", "*moderation*"];

fn same_patterns(list: &[String], default: &[&str]) -> bool {
    let mut a: Vec<String> = list.iter().map(|x| x.to_lowercase()).collect();
    let mut b: Vec<String> = default.iter().map(|x| x.to_lowercase()).collect();
    a.sort();
    b.sort();
    a == b
}

/// Is the list one of the two default lists, and not a choice of the user?
pub fn is_default_exclude(list: &[String]) -> bool {
    same_patterns(list, &DEFAULT_EXCLUDE) || same_patterns(list, &OLD_DEFAULT_EXCLUDE)
}

/// The default text of the exclude input.
pub fn default_exclude_text() -> String {
    DEFAULT_EXCLUDE.join(", ")
}

/// The settings of a discovery provider that a hand-written provider does not have.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoverySettings {
    /// The default context window for a model whose endpoint gives none. Empty: no default.
    pub context_window: String,
    pub max_tokens: String,
    pub reasoning: bool,
    pub image_input: bool,
    /// Patterns as typed, separated by commas or lines. Empty include allows all ids.
    pub include: String,
    pub exclude: String,
}

/// Split the text of a pattern input.
pub fn parse_patterns(text: &str) -> Vec<String> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Does the case-insensitive glob `pattern` match `id`? `*` is any text, `?` is one character.
/// The pi extension uses the same rule.
pub fn glob_match(pattern: &str, id: &str) -> bool {
    fn go(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some('?') => !s.is_empty() && go(&p[1..], &s[1..]),
            Some(c) => s.first() == Some(c) && go(&p[1..], &s[1..]),
        }
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let s: Vec<char> = id.to_lowercase().chars().collect();
    go(&p, &s)
}

/// The ids that a provider shows: all includes, then the excludes. With a default exclude list,
/// an include pattern without `*` and `?` (one id) keeps its id. The extension also leaves out
/// the ids that the pi catalog knows only as image models. The page does not see the catalog.
pub fn filter_ids(ids: &[String], settings: &DiscoverySettings) -> Vec<String> {
    let include = parse_patterns(&settings.include);
    let mut exclude = parse_patterns(&settings.exclude);
    let default = is_default_exclude(&exclude);
    if default {
        exclude = DEFAULT_EXCLUDE.iter().map(|x| (*x).to_owned()).collect();
    }
    ids.iter()
        .filter(|id| {
            (include.is_empty() || include.iter().any(|p| glob_match(p, id)))
                && (!exclude.iter().any(|p| glob_match(p, id))
                    || (default
                        && include
                            .iter()
                            .any(|p| !p.contains(['*', '?']) && glob_match(p, id))))
        })
        .cloned()
        .collect()
}

/// A line of the preview: a listed id, and what the page can say about it without the metadata
/// of the endpoint (the extension reads that when a session starts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRow {
    pub id: String,
    /// `false` if the include or exclude patterns leave the id out.
    pub shown: bool,
    /// The override fields of the model, as text for the user. Empty if none.
    pub note: String,
}

/// The preview of a list of ids: each id with the filter result and its override.
pub fn preview(ids: &[String], form: &ProviderForm) -> Vec<PreviewRow> {
    let settings = form.discovery.clone().unwrap_or_default();
    let shown = filter_ids(ids, &settings);
    ids.iter()
        .map(|id| {
            let o = form.models.iter().find(|m| m.id.trim() == id);
            let mut parts = Vec::new();
            if let Some(o) = o {
                if !o.name.trim().is_empty() {
                    parts.push(format!("name {}", o.name.trim()));
                }
                if !o.context_window.trim().is_empty() {
                    parts.push(format!("context {}", o.context_window.trim()));
                }
                if !o.max_tokens.trim().is_empty() {
                    parts.push(format!("output {}", o.max_tokens.trim()));
                }
                if o.reasoning {
                    parts.push("reasoning".to_owned());
                }
                if o.image_input {
                    parts.push("images".to_owned());
                }
            }
            PreviewRow {
                id: id.clone(),
                shown: shown.contains(id),
                note: parts.join(", "),
            }
        })
        .collect()
}

/// The parsed file. It holds the whole JSON object, so that a write keeps everything.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveryFile {
    root: Map<String, Value>,
}

impl DiscoveryFile {
    pub fn new_file() -> Self {
        let mut root = Map::new();
        root.insert("providers".to_owned(), Value::Object(Map::new()));
        Self { root }
    }

    /// An empty text is a new file. A text that is not a JSON object with an object
    /// `providers` is an error: the page must not write it.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::new_file());
        }
        let value: Value = serde_json::from_str(text)
            .map_err(|e| format!("{FILE_NAME} is not valid JSON: {e}."))?;
        let Value::Object(root) = value else {
            return Err(format!("{FILE_NAME} is not a JSON object."));
        };
        if root.get("providers").is_some_and(|p| !p.is_object()) {
            return Err(format!(
                "The \"providers\" key of {FILE_NAME} is not an object."
            ));
        }
        Ok(Self { root })
    }

    pub fn to_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(&Value::Object(self.root.clone()))
            .expect("a JSON value always serializes");
        text.push('\n');
        text
    }

    fn providers(&self) -> Option<&Map<String, Value>> {
        self.root.get("providers")?.as_object()
    }

    pub fn provider_ids(&self) -> Vec<String> {
        self.providers()
            .map(|p| p.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The form values of a provider. `form.discovery` is always `Some`.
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
        let defaults = p.get("defaults").and_then(Value::as_object);
        let number = |m: Option<&Map<String, Value>>, key: &str| {
            m.and_then(|m| m.get(key))
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
                .unwrap_or_default()
        };
        let flag = |m: Option<&Map<String, Value>>, key: &str| {
            m.and_then(|m| m.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let list = |key: &str, fallback: String| match p.get(key).and_then(Value::as_array) {
            Some(a) => a
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            None => fallback,
        };
        let models = p
            .get("overrides")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(id, v)| {
                        let v = v.as_object()?;
                        Some(ModelForm {
                            id: id.clone(),
                            source_id: id.clone(),
                            name: v
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            context_window: number(Some(v), "contextWindow"),
                            max_tokens: number(Some(v), "maxTokens"),
                            reasoning: flag(Some(v), "reasoning"),
                            image_input: flag(Some(v), "imageInput"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(ProviderForm {
            id: id.to_owned(),
            name: text("name"),
            base_url: text("baseUrl"),
            api: text("api"),
            headers,
            models,
            key_choice: if p.get("key").and_then(Value::as_str) == Some("none") {
                KeyChoice::NoKey
            } else {
                KeyChoice::NeedsKey
            },
            discovery: Some(DiscoverySettings {
                context_window: number(defaults, "contextWindow"),
                max_tokens: number(defaults, "maxTokens"),
                reasoning: flag(defaults, "reasoning"),
                image_input: flag(defaults, "imageInput"),
                include: list("include", String::new()),
                exclude: list("exclude", default_exclude_text()),
            }),
        })
    }

    /// Write the form into `providers.<id>`. Fields that the form does not show stay.
    pub fn set_provider(&mut self, form: &ProviderForm) {
        let settings = form.discovery.clone().unwrap_or_default();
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
        if form.key_choice == KeyChoice::NoKey {
            p.insert("key".to_owned(), json!("none"));
        } else {
            p.remove("key");
        }
        if form.headers.is_empty() {
            p.remove("headers");
        } else {
            let headers: Map<String, Value> = form
                .headers
                .iter()
                .map(|(n, v)| (n.clone(), json!(v)))
                .collect();
            p.insert("headers".to_owned(), Value::Object(headers));
        }
        let mut defaults = p
            .get("defaults")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        set_number(&mut defaults, "contextWindow", &settings.context_window);
        set_number(&mut defaults, "maxTokens", &settings.max_tokens);
        set_flag(&mut defaults, "reasoning", settings.reasoning);
        set_flag(&mut defaults, "imageInput", settings.image_input);
        if defaults.is_empty() {
            p.remove("defaults");
        } else {
            p.insert("defaults".to_owned(), Value::Object(defaults));
        }
        // `include` can be empty (all ids), `exclude` is always written, so that an empty list
        // is not the default list.
        p.insert(
            "include".to_owned(),
            json!(parse_patterns(&settings.include)),
        );
        p.insert(
            "exclude".to_owned(),
            json!(parse_patterns(&settings.exclude)),
        );
        let old = p
            .get("overrides")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut overrides = Map::new();
        for m in &form.models {
            let id = m.id.trim();
            let source = if m.source_id.is_empty() {
                id
            } else {
                m.source_id.as_str()
            };
            let mut o = old
                .get(source)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            set_text(&mut o, "name", &m.name);
            set_number(&mut o, "contextWindow", &m.context_window);
            set_number(&mut o, "maxTokens", &m.max_tokens);
            // A checked box forces the value on. An unchecked box leaves it to the endpoint.
            set_flag(&mut o, "reasoning", m.reasoning);
            set_flag(&mut o, "imageInput", m.image_input);
            overrides.insert(id.to_owned(), Value::Object(o));
        }
        if overrides.is_empty() {
            p.remove("overrides");
        } else {
            p.insert("overrides".to_owned(), Value::Object(overrides));
        }
    }

    pub fn remove_provider(&mut self, id: &str) -> bool {
        self.root
            .get_mut("providers")
            .and_then(Value::as_object_mut)
            .is_some_and(|p| p.shift_remove(id).is_some())
    }
}

/// The name of the file.
pub const FILE_NAME: &str = "perry-providers.json";

fn set_text(map: &mut Map<String, Value>, key: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        map.remove(key);
    } else {
        map.insert(key.to_owned(), json!(text));
    }
}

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

fn set_flag(map: &mut Map<String, Value>, key: &str, on: bool) {
    if on {
        map.insert(key.to_owned(), json!(true));
    } else {
        map.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> ProviderForm {
        ProviderForm {
            id: "llm".to_owned(),
            name: "Local".to_owned(),
            base_url: "http://llm.example.org/v1".to_owned(),
            api: "openai-completions".to_owned(),
            discovery: Some(DiscoverySettings {
                exclude: default_exclude_text(),
                ..DiscoverySettings::default()
            }),
            ..ProviderForm::default()
        }
    }

    #[test]
    fn a_form_writes_and_reads_back() {
        let mut f = DiscoveryFile::new_file();
        let mut form = form();
        form.key_choice = KeyChoice::NoKey;
        form.headers = vec![("x-team".to_owned(), "a".to_owned())];
        form.discovery = Some(DiscoverySettings {
            context_window: "32000".to_owned(),
            max_tokens: "4096".to_owned(),
            reasoning: true,
            image_input: false,
            include: "qwen*, llama*".to_owned(),
            exclude: String::new(),
        });
        form.models = vec![ModelForm {
            id: "qwen-vl".to_owned(),
            name: "Qwen VL".to_owned(),
            context_window: "8000".to_owned(),
            image_input: true,
            ..ModelForm::default()
        }];
        f.set_provider(&form);
        let back = DiscoveryFile::parse(&f.to_text())
            .unwrap()
            .provider("llm")
            .unwrap();
        assert_eq!(back.base_url, form.base_url);
        assert_eq!(back.key_choice, KeyChoice::NoKey);
        assert_eq!(back.headers, form.headers);
        assert_eq!(
            back.discovery, form.discovery,
            "an empty exclude stays empty"
        );
        assert_eq!(back.models.len(), 1);
        assert_eq!(back.models[0].context_window, "8000");
        assert!(back.models[0].image_input && !back.models[0].reasoning);
        let v: Value = serde_json::from_str(&f.to_text()).unwrap();
        assert_eq!(v["providers"]["llm"]["key"], "none");
        assert_eq!(v["providers"]["llm"]["exclude"], json!([]));
        assert_eq!(v["providers"]["llm"]["include"], json!(["qwen*", "llama*"]));
        assert!(
            v["providers"]["llm"].get("apiKey").is_none(),
            "no key is ever written"
        );
    }

    #[test]
    fn unknown_content_stays_and_the_key_choice_removes_the_marker() {
        let text = r#"{"x-note": 1, "providers": {
            "other": {"baseUrl": "http://o.example.org", "x-o": true},
            "llm": {"baseUrl": "http://old.example.org", "key": "none", "x-keep": [1],
                    "overrides": {"m": {"name": "M", "x-m": 5}}}}}"#;
        let mut f = DiscoveryFile::parse(text).unwrap();
        let mut form = f.provider("llm").unwrap();
        assert_eq!(form.key_choice, KeyChoice::NoKey);
        form.key_choice = KeyChoice::NeedsKey;
        form.base_url = "http://new.example.org".to_owned();
        form.models[0].name = "Mine".to_owned();
        f.set_provider(&form);
        let v: Value = serde_json::from_str(&f.to_text()).unwrap();
        assert_eq!(v["x-note"], 1);
        assert_eq!(v["providers"]["other"]["x-o"], true);
        assert_eq!(v["providers"]["llm"]["x-keep"], json!([1]));
        assert_eq!(v["providers"]["llm"]["overrides"]["m"]["x-m"], 5);
        assert_eq!(v["providers"]["llm"]["overrides"]["m"]["name"], "Mine");
        assert!(v["providers"]["llm"].get("key").is_none());
        assert_eq!(v["providers"]["llm"]["baseUrl"], "http://new.example.org");
        assert!(f.remove_provider("llm") && !f.remove_provider("llm"));
        assert_eq!(f.provider_ids(), vec!["other".to_owned()]);
    }

    #[test]
    fn a_file_without_lists_has_the_default_exclude() {
        let f = DiscoveryFile::parse(r#"{"providers": {"a": {"baseUrl": "http://x"}}}"#).unwrap();
        let d = f.provider("a").unwrap().discovery.unwrap();
        assert_eq!(d.exclude, default_exclude_text());
        assert_eq!(d.include, "");
    }

    #[test]
    fn bad_files_are_errors() {
        assert!(DiscoveryFile::parse("nope").is_err());
        assert!(DiscoveryFile::parse("[]").is_err());
        assert!(DiscoveryFile::parse(r#"{"providers": []}"#).is_err());
        assert_eq!(
            DiscoveryFile::parse("  ").unwrap(),
            DiscoveryFile::new_file()
        );
    }

    #[test]
    fn the_filters_match_the_extension_rules() {
        assert!(glob_match("*Embed*", "text-EMBEDDING-3"));
        assert!(glob_match("gpt-?", "gpt-4"));
        assert!(!glob_match("gpt-?", "gpt-44"));
        let ids: Vec<String> = [
            "gpt-4o",
            "text-embedding-3",
            "whisper-1",
            "tts-1",
            "dall-e-3",
            "omni-moderation",
            "llama",
        ]
        .map(str::to_owned)
        .to_vec();
        let defaults = DiscoverySettings {
            exclude: default_exclude_text(),
            ..DiscoverySettings::default()
        };
        assert_eq!(filter_ids(&ids, &defaults), vec!["gpt-4o", "llama"]);
        let only = DiscoverySettings {
            include: "gpt*\nllama".to_owned(),
            exclude: "llama".to_owned(),
            ..DiscoverySettings::default()
        };
        assert_eq!(filter_ids(&ids, &only), vec!["gpt-4o"]);
    }

    #[test]
    fn the_default_list_has_the_new_patterns_and_an_exact_include_wins() {
        let ids: Vec<String> = [
            "gpt-4o",
            "gpt-image-2",
            "x-realtime",
            "x-audio",
            "a-transcribe",
            "llama",
        ]
        .map(str::to_owned)
        .to_vec();
        let defaults = DiscoverySettings {
            exclude: default_exclude_text(),
            ..DiscoverySettings::default()
        };
        assert_eq!(filter_ids(&ids, &defaults), vec!["gpt-4o", "llama"]);
        // The default list of the previous version counts as the default list.
        let old = DiscoverySettings {
            exclude: "*embed*, *tts*, *whisper*, *dall-e*, *moderation*".to_owned(),
            ..DiscoverySettings::default()
        };
        assert!(is_default_exclude(&parse_patterns(&old.exclude)));
        assert_eq!(filter_ids(&ids, &old), vec!["gpt-4o", "llama"]);
        // An exact id in Include stays. A pattern with `*` does not bring the image ids back.
        let exact = DiscoverySettings {
            include: "gpt-image-2, llama".to_owned(),
            ..defaults.clone()
        };
        assert_eq!(filter_ids(&ids, &exact), vec!["gpt-image-2", "llama"]);
        let wild = DiscoverySettings {
            include: "gpt-*".to_owned(),
            ..defaults
        };
        assert_eq!(filter_ids(&ids, &wild), vec!["gpt-4o"]);
        // A list of the user is the only rule.
        let mine = DiscoverySettings {
            include: "gpt-image-2".to_owned(),
            exclude: "*image*".to_owned(),
            ..DiscoverySettings::default()
        };
        assert!(filter_ids(&ids, &mine).is_empty());
    }

    #[test]
    fn the_preview_shows_the_filter_and_the_overrides() {
        let mut form = form();
        form.models = vec![ModelForm {
            id: "a".to_owned(),
            context_window: "1000".to_owned(),
            reasoning: true,
            ..ModelForm::default()
        }];
        let rows = preview(&["a".to_owned(), "x-embed".to_owned()], &form);
        assert_eq!(rows[0].note, "context 1000, reasoning");
        assert!(rows[0].shown && !rows[1].shown);
    }
}
