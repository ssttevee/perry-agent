//! Rules for the model picker (design-v3 section 3): the list by provider, the filter, the
//! model that is in effect, the thinking levels of a model, and the chip label.

use perry_protocol::ModelInfo;
use perry_protocol::rest::DefaultModel;

/// A model that the user picked: the provider and the model ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub provider: String,
    pub id: String,
}

impl Pick {
    /// The text for the `model` field of a create request (`provider/id`).
    pub fn text(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

/// The models of the list that match the filter, grouped by provider. The groups and the
/// models keep the order of the list. The filter is not case-sensitive. It matches the
/// provider, the ID and the name. Words of the filter must all match.
pub fn grouped<'a>(models: &'a [ModelInfo], filter: &str) -> Vec<(&'a str, Vec<&'a ModelInfo>)> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    let mut groups: Vec<(&str, Vec<&ModelInfo>)> = Vec::new();
    for m in models {
        let haystack = format!("{} {} {}", m.provider, m.id, m.name).to_lowercase();
        if !words.iter().all(|w| haystack.contains(w.as_str())) {
            continue;
        }
        match groups.iter_mut().find(|(p, _)| *p == m.provider) {
            Some((_, list)) => list.push(m),
            None => groups.push((&m.provider, vec![m])),
        }
    }
    groups
}

/// Find a model by provider and ID.
pub fn find<'a>(models: &'a [ModelInfo], provider: &str, id: &str) -> Option<&'a ModelInfo> {
    models.iter().find(|m| m.provider == provider && m.id == id)
}

/// Find the model that a session names. The text is the model ID, or `provider/id`. A bare ID
/// that two providers have is not clear, so it finds nothing.
pub fn find_by_text<'a>(models: &'a [ModelInfo], text: &str) -> Option<&'a ModelInfo> {
    if let Some(m) = models
        .iter()
        .find(|m| format!("{}/{}", m.provider, m.id) == text)
    {
        return Some(m);
    }
    let mut same = models.iter().filter(|m| m.id == text);
    match (same.next(), same.next()) {
        (Some(m), None) => Some(m),
        _ => None,
    }
}

/// The model that is in effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effective<'a> {
    /// A model of the list.
    Model(&'a ModelInfo),
    /// A model that the list does not have. The text is how the session or the default names it.
    Missing,
    /// No model is chosen and there is no default.
    None,
}

/// The model in effect: the pick, else the model that the session has, else the default.
///
/// `current` is the model text of a live session. A draft has none. A session with a model
/// text uses it, and it does not fall back to the default.
pub fn effective<'a>(
    models: &'a [ModelInfo],
    default: Option<&DefaultModel>,
    pick: Option<&Pick>,
    current: Option<&str>,
) -> Effective<'a> {
    let lookup = |found: Option<&'a ModelInfo>| found.map_or(Effective::Missing, Effective::Model);
    if let Some(p) = pick {
        return lookup(find(models, &p.provider, &p.id));
    }
    if let Some(text) = current {
        return lookup(find_by_text(models, text));
    }
    match default {
        Some(d) => lookup(find(models, &d.provider, &d.id)),
        None => Effective::None,
    }
}

/// The thinking levels of the model in effect. A model without reasoning, a missing model and
/// no model have `["off"]`.
pub fn levels(effective: Effective<'_>) -> Vec<String> {
    match effective {
        Effective::Model(m) if !m.thinking_levels.is_empty() => m.thinking_levels.clone(),
        _ => vec!["off".to_owned()],
    }
}

/// Keep the thinking level if the model has it. Else use no level (the default).
pub fn keep_thinking(levels: &[String], thinking: Option<&str>) -> Option<String> {
    thinking
        .filter(|t| levels.iter().any(|l| l == t))
        .map(str::to_owned)
}

/// The label of the chip. It shows the model and the thinking level.
///
/// - A model in the list shows its name.
/// - A model that is not in the list shows its text, or "default model (not found)".
/// - Before the list is loaded, a session shows its model text and a draft shows "default model".
pub fn chip_label(
    loaded: bool,
    effective: Effective<'_>,
    pick: Option<&Pick>,
    current: Option<&str>,
    thinking: Option<&str>,
) -> String {
    let base = match effective {
        Effective::Model(m) if pick.is_none() && current.is_none() => {
            format!("{} (default)", m.name)
        }
        Effective::Model(m) => m.name.clone(),
        Effective::Missing if loaded => match (pick, current) {
            (Some(p), _) => p.text(),
            (None, Some(c)) => c.to_owned(),
            (None, None) => "default model (not found)".to_owned(),
        },
        _ => match (pick, current) {
            (Some(p), _) => p.text(),
            (None, Some(c)) => c.to_owned(),
            (None, None) => "default model".to_owned(),
        },
    };
    match thinking {
        Some(t) => format!("{base} · {t}"),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str, name: &str, levels: &[&str]) -> ModelInfo {
        ModelInfo {
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            reasoning: levels.len() > 1,
            thinking_levels: levels.iter().map(|s| (*s).to_owned()).collect(),
            input: Vec::new(),
        }
    }

    fn list() -> Vec<ModelInfo> {
        vec![
            model("fast", "f1", "Fast One", &["off"]),
            model("deep", "d1", "Deep One", &["off", "low", "high"]),
            model("fast", "f2", "Fast Two", &["off"]),
        ]
    }

    fn default(provider: &str, id: &str) -> DefaultModel {
        DefaultModel {
            provider: provider.to_owned(),
            id: id.to_owned(),
            thinking: None,
        }
    }

    #[test]
    fn groups_keep_the_order_of_the_list() {
        let models = list();
        let g = grouped(&models, "");
        let names: Vec<_> = g
            .iter()
            .map(|(p, ms)| (*p, ms.iter().map(|m| m.id.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(names, [("fast", vec!["f1", "f2"]), ("deep", vec!["d1"])]);
    }

    #[test]
    fn the_filter_matches_provider_id_and_name_in_any_case() {
        let models = list();
        assert_eq!(grouped(&models, "DEEP").len(), 1);
        assert_eq!(grouped(&models, "f2")[0].1.len(), 1);
        assert_eq!(grouped(&models, "fast two")[0].1[0].id, "f2");
        assert_eq!(grouped(&models, "fast d1").len(), 0);
        assert!(grouped(&models, "zzz").is_empty());
        assert_eq!(grouped(&models, "  ").len(), 2);
    }

    #[test]
    fn a_session_model_matches_by_id_or_by_provider_and_id() {
        let models = list();
        assert_eq!(find_by_text(&models, "d1").unwrap().provider, "deep");
        assert_eq!(find_by_text(&models, "fast/f2").unwrap().id, "f2");
        assert!(find_by_text(&models, "nope").is_none());
        let mut twice = list();
        twice.push(model("other", "d1", "Other", &["off"]));
        assert!(
            find_by_text(&twice, "d1").is_none(),
            "two providers have d1"
        );
        assert_eq!(find_by_text(&twice, "other/d1").unwrap().provider, "other");
    }

    #[test]
    fn the_effective_model_follows_pick_then_session_then_default() {
        let models = list();
        let d = default("deep", "d1");
        let pick = Pick {
            provider: "fast".into(),
            id: "f1".into(),
        };
        let id_of = |e: Effective| match e {
            Effective::Model(m) => m.id.clone(),
            Effective::Missing => "missing".to_owned(),
            Effective::None => "none".to_owned(),
        };
        assert_eq!(
            id_of(effective(&models, Some(&d), Some(&pick), Some("d1"))),
            "f1"
        );
        assert_eq!(id_of(effective(&models, Some(&d), None, Some("f2"))), "f2");
        assert_eq!(id_of(effective(&models, Some(&d), None, None)), "d1");
        assert_eq!(id_of(effective(&models, None, None, None)), "none");
        let gone = default("gone", "x");
        assert_eq!(
            id_of(effective(&models, Some(&gone), None, None)),
            "missing"
        );
        assert_eq!(
            id_of(effective(&models, Some(&d), None, Some("old"))),
            "missing"
        );
    }

    #[test]
    fn a_model_without_reasoning_has_only_off() {
        let models = list();
        assert_eq!(levels(Effective::Model(&models[0])), ["off"]);
        assert_eq!(levels(Effective::Model(&models[1])), ["off", "low", "high"]);
        assert_eq!(levels(Effective::Missing), ["off"]);
        assert_eq!(levels(Effective::None), ["off"]);
    }

    #[test]
    fn a_level_that_the_model_lacks_is_dropped() {
        let l = vec!["off".to_owned(), "low".to_owned()];
        assert_eq!(keep_thinking(&l, Some("low")).as_deref(), Some("low"));
        assert_eq!(keep_thinking(&l, Some("high")), None);
        assert_eq!(keep_thinking(&l, None), None);
    }

    #[test]
    fn the_label_shows_the_state() {
        let models = list();
        let m = Effective::Model(&models[1]);
        assert_eq!(
            chip_label(false, Effective::None, None, None, None),
            "default model"
        );
        assert_eq!(
            chip_label(true, m, None, None, Some("low")),
            "Deep One (default) · low"
        );
        let pick = Pick {
            provider: "deep".into(),
            id: "d1".into(),
        };
        assert_eq!(chip_label(true, m, Some(&pick), None, None), "Deep One");
        assert_eq!(
            chip_label(true, Effective::Missing, None, None, None),
            "default model (not found)"
        );
        assert_eq!(
            chip_label(true, Effective::Missing, None, Some("old"), None),
            "old"
        );
        assert_eq!(
            chip_label(false, Effective::None, None, Some("d1"), None),
            "d1"
        );
    }
}
