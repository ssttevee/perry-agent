//! The logic of the JSON Schema form (WI-058). It does not use GPUI, so unit tests run without a
//! window. The widget is `widgets/schema_form.rs`. WI-059 reuses both for extension settings.
//!
//! - [`build_fields`] turns a JSON Schema into a flat list of [`Field`] values. A field has one
//!   control kind ([`FieldKind`]). An object with `properties` gives one field for each property.
//! - [`FormState`] holds the file of one layer and the edits of the user. A change touches only
//!   its own path, so all other keys of the file stay as they are (also keys that the schema
//!   does not know).
//! - The parse helpers check what the user typed before it goes into the state.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The path of a key in the settings object, for example `["compaction", "enabled"]`.
pub type Path = Vec<String>;

/// The path as one text, for example `compaction.enabled`.
pub fn path_key(path: &[String]) -> String {
    path.join(".")
}

/// One option of a select.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: Value,
    pub label: String,
}

/// The control of a field.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// A switch.
    Bool,
    /// One of a fixed list (`enum`, or `anyOf` of `const`).
    Select(Vec<Choice>),
    /// A number field with optional limits.
    Number {
        integer: bool,
        min: Option<f64>,
        max: Option<f64>,
    },
    Text,
    /// An array of strings. The editor has one item on each line.
    StringList,
    /// Any other shape: a JSON editor with a parse check.
    Json,
}

/// One row of the form.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub path: Path,
    pub title: String,
    pub description: Option<String>,
    pub default: Option<Value>,
    pub kind: FieldKind,
    /// The section of the form. The host sets it (for pi: the `perry.group` annotation).
    pub group: String,
    /// A short text that shows under the description. The host sets it.
    pub warning: Option<String>,
    /// The value is set by the host. The row is read-only. The host sets it.
    pub forced: Option<Value>,
}

impl Field {
    /// The key of the field as one text.
    pub fn key(&self) -> String {
        path_key(&self.path)
    }

    /// The first part of the path.
    pub fn top(&self) -> &str {
        self.path.first().map_or("", String::as_str)
    }
}

/// The deepest nesting of objects that gets its own fields. Deeper objects are JSON editors.
const MAX_DEPTH: usize = 3;

/// "defaultThinkingLevel" becomes "Default thinking level".
pub fn humanize(key: &str) -> String {
    let mut out = String::new();
    for (i, c) in key.chars().enumerate() {
        if c == '_' || c == '-' {
            out.push(' ');
        } else if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if i == 0 {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Follow `$ref` values that point into the same document (`#/$defs/Name`).
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let mut node = node;
    for _ in 0..8 {
        let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
            return node;
        };
        match reference
            .strip_prefix('#')
            .and_then(|pointer| root.pointer(pointer))
        {
            Some(target) => node = target,
            None => return node,
        }
    }
    node
}

fn choice(value: &Value) -> Choice {
    Choice {
        value: value.clone(),
        label: match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
    }
}

/// The control for a schema node.
pub fn kind_of(root: &Value, node: &Value) -> FieldKind {
    let node = resolve(root, node);
    if let Some(values) = node.get("enum").and_then(Value::as_array)
        && !values.is_empty()
    {
        return FieldKind::Select(values.iter().map(choice).collect());
    }
    if let Some(value) = node.get("const") {
        return FieldKind::Select(vec![choice(value)]);
    }
    if let Some(variants) = ["anyOf", "oneOf"]
        .into_iter()
        .find_map(|k| node.get(k).and_then(Value::as_array))
    {
        let consts: Vec<&Value> = variants
            .iter()
            .map(|v| resolve(root, v).get("const"))
            .collect::<Option<_>>()
            .unwrap_or_default();
        if !variants.is_empty() && consts.len() == variants.len() {
            return FieldKind::Select(consts.into_iter().map(choice).collect());
        }
        return FieldKind::Json;
    }
    match node.get("type").and_then(Value::as_str) {
        Some("boolean") => FieldKind::Bool,
        Some(t @ ("integer" | "number")) => FieldKind::Number {
            integer: t == "integer",
            min: node.get("minimum").and_then(Value::as_f64),
            max: node.get("maximum").and_then(Value::as_f64),
        },
        Some("string") => FieldKind::Text,
        Some("array")
            if node
                .get("items")
                .map(|i| resolve(root, i))
                .and_then(|i| i.get("type"))
                .and_then(Value::as_str)
                == Some("string") =>
        {
            FieldKind::StringList
        }
        _ => FieldKind::Json,
    }
}

fn add_fields(
    root: &Value,
    node: &Value,
    path: &mut Path,
    parent_title: Option<&str>,
    out: &mut Vec<Field>,
) {
    let node = resolve(root, node);
    if node.get("deprecated").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let is_object = node.get("type").and_then(Value::as_str) == Some("object");
    if is_object
        && path.len() < MAX_DEPTH
        && let Some(props) = node.get("properties").and_then(Value::as_object)
        && !props.is_empty()
    {
        let title = path.last().map(|k| humanize(k)).unwrap_or_default();
        let title = match parent_title {
            Some(parent) => format!("{parent} · {title}"),
            None => title,
        };
        for (key, child) in props {
            path.push(key.clone());
            add_fields(root, child, path, Some(&title), out);
            path.pop();
        }
        return;
    }
    let own = path.last().map(|k| humanize(k)).unwrap_or_default();
    out.push(Field {
        path: path.clone(),
        title: match parent_title {
            Some(parent) => format!("{parent} · {own}"),
            None => own,
        },
        description: node
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned),
        default: node.get("default").cloned(),
        kind: kind_of(root, node),
        group: String::new(),
        warning: None,
        forced: None,
    });
}

/// The fields of a schema, in the order of its `properties`. The key `$schema` has no field.
/// An object with `properties` has one field for each property (up to [`MAX_DEPTH`] levels).
pub fn build_fields(schema: &Value) -> Vec<Field> {
    let mut out = Vec::new();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return out;
    };
    for (key, node) in props {
        if key == "$schema" {
            continue;
        }
        let mut path = vec![key.clone()];
        add_fields(schema, node, &mut path, None, &mut out);
    }
    out
}

/// The field for a key that the schema does not know: a JSON editor.
pub fn other_field(key: &str, group: &str) -> Field {
    Field {
        path: vec![key.to_owned()],
        title: key.to_owned(),
        description: None,
        default: None,
        kind: FieldKind::Json,
        group: group.to_owned(),
        warning: None,
        forced: None,
    }
}

/// `true` if the field matches the search text (case does not matter). The text matches the
/// title, the key and the description.
pub fn matches(field: &Field, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty()
        || q.split_whitespace().all(|word| {
            field.title.to_lowercase().contains(word)
                || field.key().to_lowercase().contains(word)
                || field
                    .description
                    .as_deref()
                    .is_some_and(|d| d.to_lowercase().contains(word))
        })
}

/// The indexes of the fields that match, grouped. The groups of `order` come first in that
/// order. Other groups follow in the order of their first field. A group with no match is left
/// out.
pub fn grouped(fields: &[Field], query: &str, order: &[&str]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = order
        .iter()
        .map(|g| ((*g).to_owned(), Vec::new()))
        .collect();
    for (i, field) in fields.iter().enumerate() {
        if !matches(field, query) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| *g == field.group) {
            Some((_, items)) => items.push(i),
            None => groups.push((field.group.clone(), vec![i])),
        }
    }
    groups.retain(|(_, items)| !items.is_empty());
    groups
}

// ---- the state of the form ----

/// The value at a path.
pub fn get_in<'a>(map: &'a Map<String, Value>, path: &[String]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    let value = map.get(first)?;
    if rest.is_empty() {
        Some(value)
    } else {
        get_in(value.as_object()?, rest)
    }
}

fn set_in(map: &mut Map<String, Value>, path: &[String], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert(first.clone(), value);
        return;
    }
    let child = map
        .entry(first.clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    if let Some(child) = child.as_object_mut() {
        set_in(child, rest, value);
    }
}

/// Remove the value. A parent object that has no key left goes too.
fn remove_in(map: &mut Map<String, Value>, path: &[String]) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.remove(first);
        return;
    }
    if let Some(child) = map.get_mut(first).and_then(Value::as_object_mut) {
        remove_in(child, rest);
        if child.is_empty() {
            map.remove(first);
        }
    }
}

/// The text of a settings file: plain JSON, two-space indents, sorted top-level keys, a final
/// newline. It is the format that pi writes.
pub fn serialize(settings: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = settings.keys().collect();
    keys.sort();
    let mut sorted = Map::new();
    for key in keys {
        sorted.insert(key.clone(), settings[key].clone());
    }
    let mut text =
        serde_json::to_string_pretty(&Value::Object(sorted)).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

/// Read the text of a layer file. An empty file is an empty object.
pub fn parse_layer(text: &str) -> Result<Map<String, Value>, String> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("The file is not a JSON object.".to_owned()),
        Err(e) => Err(format!("The file is not valid JSON: {e}")),
    }
}

/// The file of one layer and the edits of the user.
///
/// The edits are the source of truth for the changes. [`FormState::rebase`] puts them on a new
/// version of the file after a conflict.
#[derive(Debug, Clone, Default)]
pub struct FormState {
    original: Map<String, Value>,
    /// `Some(value)` sets the path. `None` removes it.
    edits: BTreeMap<Path, Option<Value>>,
    current: Map<String, Value>,
}

impl FormState {
    pub fn new(original: Map<String, Value>) -> Self {
        Self {
            current: original.clone(),
            original,
            edits: BTreeMap::new(),
        }
    }

    fn rebuild(&mut self) {
        self.current = self.original.clone();
        for (path, edit) in &self.edits {
            match edit {
                Some(value) => set_in(&mut self.current, path, value.clone()),
                None => remove_in(&mut self.current, path),
            }
        }
    }

    /// The value in this layer now (with the edits).
    pub fn get(&self, path: &[String]) -> Option<&Value> {
        get_in(&self.current, path)
    }

    /// The file with the edits.
    pub fn settings(&self) -> &Map<String, Value> {
        &self.current
    }

    /// The file as it was loaded.
    pub fn original(&self) -> &Map<String, Value> {
        &self.original
    }

    /// Set a value in this layer.
    pub fn set(&mut self, path: &[String], value: Value) {
        self.edits.retain(|p, _| !p.starts_with(path));
        self.edits.insert(path.to_vec(), Some(value));
        self.rebuild();
    }

    /// Remove the key from this layer ("Reset").
    pub fn reset(&mut self, path: &[String]) {
        self.edits.retain(|p, _| !p.starts_with(path));
        self.edits.insert(path.to_vec(), None);
        self.rebuild();
    }

    /// `true` if the edits make the file different from the loaded one.
    pub fn is_dirty(&self) -> bool {
        self.current != self.original
    }

    /// Drop all edits.
    pub fn discard(&mut self) {
        self.edits.clear();
        self.rebuild();
    }

    /// Use a new version of the file. The edits stay and apply on top of it.
    pub fn rebase(&mut self, original: Map<String, Value>) {
        self.original = original;
        self.rebuild();
    }

    /// The file was saved as `saved`. The edits that it holds are done and go away. An edit that
    /// the saved file does not hold (the user made it during the save) stays.
    pub fn commit(&mut self, saved: Map<String, Value>) {
        self.edits.retain(|path, edit| match edit {
            Some(value) => get_in(&saved, path) != Some(value),
            None => get_in(&saved, path).is_some(),
        });
        self.original = saved;
        self.rebuild();
    }

    /// The text to save.
    pub fn to_text(&self) -> String {
        serialize(&self.current)
    }

    /// The top-level keys of the file that the schema does not know.
    pub fn unknown_keys(&self, schema: &Value) -> Vec<String> {
        let props = schema.get("properties").and_then(Value::as_object);
        self.current
            .keys()
            .filter(|k| props.is_none_or(|p| !p.contains_key(*k)))
            .cloned()
            .collect()
    }
}

// ---- what the user types ----

fn show_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

/// Check the text of a number field.
pub fn parse_number(
    text: &str,
    integer: bool,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<Value, String> {
    let text = text.trim();
    let number: f64 = text
        .parse()
        .map_err(|_| "Enter a number.".to_owned())
        .and_then(|n: f64| {
            if n.is_finite() {
                Ok(n)
            } else {
                Err("Enter a number.".to_owned())
            }
        })?;
    if integer && number.fract() != 0.0 {
        return Err("Enter a whole number.".to_owned());
    }
    if let Some(min) = min
        && number < min
    {
        return Err(format!("The value must be at least {}.", show_number(min)));
    }
    if let Some(max) = max
        && number > max
    {
        return Err(format!("The value must be at most {}.", show_number(max)));
    }
    if number.fract() == 0.0 && number.abs() < 9.0e15 {
        Ok(Value::from(number as i64))
    } else {
        serde_json::Number::from_f64(number)
            .map(Value::Number)
            .ok_or_else(|| "Enter a number.".to_owned())
    }
}

/// The items of a list editor: one on each line. Empty lines go away.
pub fn parse_list(text: &str) -> Vec<Value> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| Value::String(l.to_owned()))
        .collect()
}

/// The text of a list editor for a value.
pub fn list_text(value: &Value) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|i| match i {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// Check the text of a JSON editor.
pub fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("This is not valid JSON: {e}"))
}

/// The text that the control of a field shows for a value.
pub fn value_text(kind: &FieldKind, value: &Value) -> String {
    match (kind, value) {
        (FieldKind::StringList, v) => list_text(v),
        (FieldKind::Json, v) => serde_json::to_string_pretty(v).unwrap_or_default(),
        (_, Value::String(s)) => s.clone(),
        (_, other) => other.to_string(),
    }
}

/// A short text for a value, for the line "Default: …".
pub fn brief(value: &Value) -> String {
    match value {
        Value::String(s) if s.is_empty() => "\"\"".to_owned(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Where the shown value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// This layer sets the key.
    Here,
    /// A layer below sets the key (for a workspace: the Instance layer).
    Inherited,
    /// No layer sets it. The default of pi applies.
    Default,
}

pub fn source(here: bool, inherited: bool) -> Source {
    if here {
        Source::Here
    } else if inherited {
        Source::Inherited
    } else {
        Source::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "$schema": {"type": "string"},
                "name": {"type": "string", "description": "A name."},
                "level": {"$ref": "#/$defs/Level"},
                "mode": {"anyOf": [
                    {"type": "string", "const": "a"},
                    {"type": "string", "const": "b"}], "default": "a"},
                "flag": {"type": "boolean", "default": true},
                "count": {"type": "integer", "minimum": 0, "maximum": 10},
                "ratio": {"type": "number"},
                "tags": {"type": "array", "items": {"type": "string"}},
                "mixed": {"anyOf": [{"type": "number", "minimum": 0},
                    {"type": "string", "const": "disabled"}]},
                "blob": {"type": "object", "patternProperties": {"^.*$": {"type": "string"}}},
                "old": {"type": "boolean", "deprecated": true},
                "retry": {"type": "object", "properties": {
                    "enabled": {"type": "boolean"},
                    "maxRetries": {"type": "number", "default": 3}}}
            },
            "$defs": {"Level": {"enum": ["low", "high"]}}
        })
    }

    fn by_key(fields: &[Field], key: &str) -> Field {
        fields.iter().find(|f| f.key() == key).unwrap().clone()
    }

    #[test]
    fn the_schema_maps_to_controls() {
        let fields = build_fields(&schema());
        assert!(
            fields
                .iter()
                .all(|f| f.top() != "$schema" && f.top() != "old")
        );
        assert_eq!(by_key(&fields, "name").kind, FieldKind::Text);
        assert_eq!(
            by_key(&fields, "name").description.as_deref(),
            Some("A name.")
        );
        assert_eq!(by_key(&fields, "flag").kind, FieldKind::Bool);
        assert_eq!(by_key(&fields, "flag").default, Some(json!(true)));
        assert_eq!(by_key(&fields, "tags").kind, FieldKind::StringList);
        assert_eq!(by_key(&fields, "blob").kind, FieldKind::Json);
        // A number or a constant string is not a select. The JSON editor takes it.
        assert_eq!(by_key(&fields, "mixed").kind, FieldKind::Json);
        assert_eq!(
            by_key(&fields, "count").kind,
            FieldKind::Number {
                integer: true,
                min: Some(0.),
                max: Some(10.)
            }
        );
        assert_eq!(
            by_key(&fields, "ratio").kind,
            FieldKind::Number {
                integer: false,
                min: None,
                max: None
            }
        );
    }

    #[test]
    fn a_const_anyof_and_an_enum_ref_make_selects() {
        let fields = build_fields(&schema());
        let labels = |key: &str| match by_key(&fields, key).kind {
            FieldKind::Select(c) => c.into_iter().map(|c| c.label).collect::<Vec<_>>(),
            other => panic!("not a select: {other:?}"),
        };
        assert_eq!(labels("mode"), ["a", "b"]);
        assert_eq!(labels("level"), ["low", "high"]);
    }

    #[test]
    fn an_object_with_properties_gives_one_field_for_each_property() {
        let fields = build_fields(&schema());
        let enabled = by_key(&fields, "retry.enabled");
        assert_eq!(enabled.path, ["retry", "enabled"]);
        assert_eq!(enabled.title, "Retry · Enabled");
        assert_eq!(by_key(&fields, "retry.maxRetries").default, Some(json!(3)));
        assert!(fields.iter().all(|f| f.key() != "retry"));
    }

    #[test]
    fn the_real_pi_schema_gives_fields() {
        let real: Value =
            serde_json::from_str(include_str!("../../../fixture/pi-settings.schema.json")).unwrap();
        let fields = build_fields(&real);
        assert!(fields.len() > 60, "{} fields", fields.len());
        let thinking = by_key(&fields, "defaultThinkingLevel");
        assert!(matches!(&thinking.kind, FieldKind::Select(c) if c.len() == 7));
        let transport = by_key(&fields, "transport");
        assert!(matches!(&transport.kind, FieldKind::Select(c) if c.len() == 4));
        assert_eq!(
            by_key(&fields, "compaction.reserveTokens").kind,
            FieldKind::Number {
                integer: true,
                min: Some(0.),
                max: Some(9007199254740991.)
            }
        );
        assert_eq!(by_key(&fields, "extensions").kind, FieldKind::StringList);
        assert_eq!(by_key(&fields, "packages").kind, FieldKind::Json);
    }

    #[test]
    fn search_matches_title_key_and_description() {
        let fields = build_fields(&schema());
        let hit = |q: &str| -> Vec<String> {
            fields
                .iter()
                .filter(|f| matches(f, q))
                .map(Field::key)
                .collect()
        };
        assert_eq!(hit("A NAME"), ["name"]);
        assert_eq!(hit("maxretries"), ["retry.maxRetries"]);
        assert_eq!(hit("retry enabled"), ["retry.enabled"]);
        assert!(hit("zzz").is_empty());
        assert_eq!(hit("  ").len(), fields.len());
    }

    #[test]
    fn groups_follow_the_order_and_leave_empty_groups_out() {
        let mut fields = build_fields(&schema());
        for f in &mut fields {
            f.group = if f.top() == "retry" { "Net" } else { "Model" }.to_owned();
        }
        let g = grouped(&fields, "", &["Net", "Missing", "Model"]);
        assert_eq!(
            g.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["Net", "Model"]
        );
        let g = grouped(&fields, "retry", &["Net", "Model"]);
        assert_eq!(g.len(), 1);
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn edits_keep_unknown_keys_and_siblings() {
        let mut state = FormState::new(obj(json!({
            "zeta": {"x": 1},
            "retry": {"enabled": true, "extra": 5},
            "apiKey": "<kept>"
        })));
        assert!(!state.is_dirty());
        state.set(&["retry".into(), "maxRetries".into()], json!(7));
        state.set(&["name".into()], json!("n"));
        assert!(state.is_dirty());
        let text = state.to_text();
        let out: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            out,
            json!({"zeta": {"x": 1}, "retry": {"enabled": true, "extra": 5, "maxRetries": 7},
                   "apiKey": "<kept>", "name": "n"})
        );
        assert!(text.ends_with("}\n"));
        // Top-level keys are sorted. Indents are two spaces.
        let keys: Vec<&str> = out
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(text.contains("\n  \"apiKey\""));
        assert_eq!(keys.len(), 4);
        assert!(text.find("apiKey").unwrap() < text.find("name").unwrap());
        assert!(text.find("name").unwrap() < text.find("retry").unwrap());
        assert!(text.find("retry").unwrap() < text.find("zeta").unwrap());
    }

    #[test]
    fn reset_removes_the_key_and_an_empty_parent() {
        let mut state = FormState::new(obj(json!({"retry": {"enabled": false}, "a": 1})));
        state.reset(&["retry".into(), "enabled".into()]);
        assert_eq!(state.settings(), &obj(json!({"a": 1})));
        // A key that was never set stays absent. A set after a reset brings it back.
        state.reset(&["nothing".into()]);
        state.set(&["retry".into(), "enabled".into()], json!(true));
        assert_eq!(
            state.get(&["retry".into(), "enabled".into()]),
            Some(&json!(true))
        );
        state.discard();
        assert!(!state.is_dirty());
        assert_eq!(state.settings(), state.original());
    }

    #[test]
    fn null_is_a_value_and_a_missing_key_is_not() {
        let mut state = FormState::new(obj(json!({"a": null})));
        assert_eq!(state.get(&["a".into()]), Some(&Value::Null));
        assert_eq!(state.get(&["b".into()]), None);
        state.set(&["b".into()], Value::Null);
        assert!(state.to_text().contains("\"b\": null"));
    }

    #[test]
    fn a_set_of_a_scalar_over_an_object_replaces_it() {
        let mut state = FormState::new(obj(json!({"a": {"b": 1}})));
        state.set(&["a".into(), "b".into(), "c".into()], json!(1));
        assert_eq!(state.settings(), &obj(json!({"a": {"b": {"c": 1}}})));
    }

    #[test]
    fn a_rebase_keeps_the_edits_on_a_new_file() {
        let mut state = FormState::new(obj(json!({"a": 1})));
        state.set(&["b".into()], json!(2));
        state.rebase(obj(json!({"a": 1, "c": 3})));
        assert_eq!(state.settings(), &obj(json!({"a": 1, "b": 2, "c": 3})));
        assert!(state.is_dirty());
    }

    #[test]
    fn a_commit_drops_the_saved_edits_so_a_later_rebase_does_not_bring_them_back() {
        let mut state = FormState::new(obj(json!({"a": 1})));
        state.set(&["b".into()], json!(2));
        state.reset(&["a".into()]);
        let saved = obj(json!({"b": 2}));
        state.commit(saved.clone());
        assert!(!state.is_dirty());
        // Another user sets `b` to 9. The rebase keeps no old edit.
        state.rebase(obj(json!({"b": 9})));
        assert_eq!(state.settings(), &obj(json!({"b": 9})));
        // An edit that the saved file does not hold stays.
        let mut state = FormState::new(Map::new());
        state.set(&["b".into()], json!(3));
        state.commit(obj(json!({"b": 2})));
        assert!(state.is_dirty());
        assert_eq!(state.get(&["b".into()]), Some(&json!(3)));
    }

    #[test]
    fn unknown_keys_are_the_keys_without_a_property() {
        let state = FormState::new(obj(json!({"name": "x", "mystery": 1, "$schema": "s"})));
        assert_eq!(state.unknown_keys(&schema()), ["mystery"]);
    }

    #[test]
    fn layer_text_is_checked() {
        assert!(parse_layer("").unwrap().is_empty());
        assert_eq!(parse_layer("{\"a\":1}").unwrap().len(), 1);
        assert!(parse_layer("[1]").is_err());
        assert!(parse_layer("{ nope").is_err());
    }

    #[test]
    fn numbers_are_checked_against_the_limits() {
        assert_eq!(parse_number(" 5 ", true, Some(0.), Some(10.)), Ok(json!(5)));
        assert_eq!(parse_number("2.5", false, None, None), Ok(json!(2.5)));
        assert_eq!(parse_number("3.0", false, None, None), Ok(json!(3)));
        assert!(parse_number("2.5", true, None, None).is_err());
        assert!(
            parse_number("-1", true, Some(0.), None)
                .unwrap_err()
                .contains("at least 0")
        );
        assert!(
            parse_number("11", true, None, Some(10.))
                .unwrap_err()
                .contains("at most 10")
        );
        assert!(parse_number("abc", false, None, None).is_err());
        assert!(parse_number("NaN", false, None, None).is_err());
        assert!(parse_number("", false, None, None).is_err());
    }

    #[test]
    fn lists_and_json_round_trip() {
        assert_eq!(parse_list(" a \n\n b\n"), [json!("a"), json!("b")]);
        assert_eq!(list_text(&json!(["a", "b"])), "a\nb");
        assert!(
            parse_json("{")
                .unwrap_err()
                .starts_with("This is not valid JSON")
        );
        assert_eq!(parse_json("[1]"), Ok(json!([1])));
    }

    #[test]
    fn the_source_prefers_this_layer() {
        assert_eq!(source(true, true), Source::Here);
        assert_eq!(source(false, true), Source::Inherited);
        assert_eq!(source(false, false), Source::Default);
    }
}
