//! Extension UI requests (design section 9.4). Pi sends `confirm`, `select`, `input` and
//! `editor`. This module decodes the raw JSON and builds the answers.

use perry_protocol::rest::UiResponse;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum DialogKind {
    Confirm {
        message: String,
    },
    Select {
        options: Vec<String>,
    },
    /// `password` is `true` for a secret answer (design v11 section 3.3). The view hides the
    /// input. `message` is the note of the server (empty for a pi `input`).
    Input {
        placeholder: String,
        message: String,
        password: bool,
    },
    Editor {
        prefill: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiDialog {
    pub id: String,
    pub title: String,
    pub kind: DialogKind,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn option_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => ["value", "label", "title"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str))
            .map(str::to_owned),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Decode one request. It returns `None` for a method that needs no answer, and for a request
/// without an ID.
pub fn parse_request(raw: &Value) -> Option<UiDialog> {
    let id = raw.get("id")?.as_str()?.to_owned();
    let title = text(raw, "title");
    let kind = match raw.get("method")?.as_str()? {
        "confirm" => DialogKind::Confirm {
            message: text(raw, "message"),
        },
        "select" => DialogKind::Select {
            options: raw
                .get("options")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(option_text).collect())
                .unwrap_or_default(),
        },
        "input" => DialogKind::Input {
            placeholder: text(raw, "placeholder"),
            message: text(raw, "message"),
            password: raw
                .get("password")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "editor" => DialogKind::Editor {
            prefill: text(raw, "prefill"),
        },
        _ => return None,
    };
    Some(UiDialog { id, title, kind })
}

/// The dialog to show now: the first request that has a decoded form.
pub fn current(requests: &[Value]) -> Option<UiDialog> {
    requests.iter().find_map(parse_request)
}

pub fn confirmed(yes: bool) -> UiResponse {
    UiResponse {
        confirmed: Some(yes),
        ..Default::default()
    }
}

pub fn value(text: impl Into<String>) -> UiResponse {
    UiResponse {
        value: Some(text.into()),
        ..Default::default()
    }
}

pub fn cancelled() -> UiResponse {
    UiResponse {
        cancelled: Some(true),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_the_four_methods() {
        let c =
            parse_request(&json!({"id":"1","method":"confirm","title":"T","message":"M"})).unwrap();
        assert_eq!(
            c.kind,
            DialogKind::Confirm {
                message: "M".into()
            }
        );
        assert_eq!(c.title, "T");
        let s = parse_request(
            &json!({"id":"2","method":"select","options":["a",{"value":"b"},3,null]}),
        )
        .unwrap();
        assert_eq!(
            s.kind,
            DialogKind::Select {
                options: vec!["a".into(), "b".into(), "3".into()]
            }
        );
        let i = parse_request(&json!({"id":"3","method":"input","placeholder":"p"})).unwrap();
        assert_eq!(
            i.kind,
            DialogKind::Input {
                placeholder: "p".into(),
                message: String::new(),
                password: false,
            }
        );
        let p = parse_request(&json!({
            "id":"5","method":"input","title":"Passphrase","message":"m","password":true
        }))
        .unwrap();
        assert_eq!(
            p.kind,
            DialogKind::Input {
                placeholder: String::new(),
                message: "m".into(),
                password: true,
            }
        );
        // A flag that is not a boolean does not make the input secret by accident, and
        // does not hide it either.
        let q = parse_request(&json!({"id":"6","method":"input","password":"yes"})).unwrap();
        assert!(matches!(
            q.kind,
            DialogKind::Input {
                password: false,
                ..
            }
        ));
        let e = parse_request(&json!({"id":"4","method":"editor","prefill":"x"})).unwrap();
        assert_eq!(
            e.kind,
            DialogKind::Editor {
                prefill: "x".into()
            }
        );
    }

    #[test]
    fn ignores_requests_that_need_no_answer() {
        assert!(parse_request(&json!({"id":"1","method":"notify"})).is_none());
        assert!(parse_request(&json!({"method":"confirm"})).is_none());
        let list = vec![
            json!({"id":"1","method":"setStatus"}),
            json!({"id":"2","method":"input"}),
        ];
        assert_eq!(current(&list).unwrap().id, "2");
        assert!(current(&[]).is_none());
    }

    #[test]
    fn answers_set_one_field() {
        assert_eq!(confirmed(false).confirmed, Some(false));
        assert_eq!(value("x").value.as_deref(), Some("x"));
        let c = cancelled();
        assert_eq!(c.cancelled, Some(true));
        assert!(c.value.is_none() && c.confirmed.is_none());
    }
}
