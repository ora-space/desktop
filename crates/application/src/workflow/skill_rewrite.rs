use crate::WorkflowGraph;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Compares two workflow graph JSON documents structurally while ignoring the top-level `viewport`
/// field and preserving exact numeric precision (including integers beyond 64 bits and high-precision
/// decimals).
pub fn graphs_equal_ignoring_viewport(
    draft_json: &str,
    published_json: &str,
) -> Result<bool, serde_json::Error> {
    if draft_json == published_json {
        return Ok(true);
    }
    let marker = choose_unique_marker(&[draft_json, published_json])?;
    let mut draft_value = parse_with_guarded_numbers(draft_json, &marker, /*normalize*/ true)?;
    let mut published_value =
        parse_with_guarded_numbers(published_json, &marker, /*normalize*/ true)?;
    if let Value::Object(map) = &mut draft_value {
        map.remove("viewport");
    }
    if let Value::Object(map) = &mut published_value {
        map.remove("viewport");
    }
    Ok(draft_value == published_value)
}

/// Rewrites exact matching `agentConfig.skills[].skillId` entries across a workflow graph JSON
/// document without altering any other field or numeric literal.
///
/// Disabled bindings are rewritten alongside enabled ones, each binding keeps its `enabled` flag,
/// and duplicate `skillId` entries created within the same node are merged in first-seen order
/// (enabled if any merged entry is enabled). Returns `(rewritten_json, changed)`.
pub fn rewrite_graph_skill_references(
    graph_json: &str,
    replacements: &[(String, String)],
) -> Result<(String, bool), serde_json::Error> {
    if replacements.is_empty() {
        return Ok((graph_json.to_string(), false));
    }
    let lookup: HashMap<&str, &str> = replacements
        .iter()
        .map(|(old_ref, new_ref)| (old_ref.as_str(), new_ref.as_str()))
        .collect();
    let marker = choose_unique_marker(&[graph_json])?;
    let mut value = parse_with_guarded_numbers(graph_json, &marker, /*normalize*/ false)?;
    // The guarded representation stores numbers as strings. Schema version 3 is a structural
    // discriminator, so restore that exact integer before selecting the graph with its owner.
    if value.get("schemaVersion").and_then(Value::as_str) == Some(format!("{marker}3").as_str()) {
        value["schemaVersion"] = Value::from(3);
    }
    let graph = WorkflowGraph::document_graph_mut(&mut value).map_err(graph_document_error)?;
    let changed = rewrite_nodes_value(graph, &lookup);
    if !changed {
        return Ok((graph_json.to_string(), false));
    }
    let serialized = serde_json::to_string(&value)?;
    Ok((restore_guarded_numbers(&serialized, &marker), true))
}

fn rewrite_nodes_value(root: &mut Value, lookup: &HashMap<&str, &str>) -> bool {
    let Some(nodes) = root.get_mut("nodes").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for node in nodes {
        if rewrite_node_skills(node, lookup) {
            changed = true;
        }
    }
    changed
}

fn rewrite_node_skills(node: &mut Value, lookup: &HashMap<&str, &str>) -> bool {
    let Some(skills) = node
        .get_mut("data")
        .and_then(|data| data.get_mut("agentConfig"))
        .and_then(|config| config.get_mut("skills"))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };

    let mut rewritten_ids = HashSet::new();
    for entry in skills.iter_mut() {
        if let Some(current_id) = entry.get("skillId").and_then(Value::as_str)
            && let Some(&replacement) = lookup.get(current_id)
            && current_id != replacement
            && let Some(obj) = entry.as_object_mut()
        {
            obj.insert(
                "skillId".to_string(),
                Value::String(replacement.to_string()),
            );
            rewritten_ids.insert(replacement);
        }
    }
    if rewritten_ids.is_empty() {
        return false;
    }

    // Merge duplicate skillIds produced by rewriting while preserving first-seen order and OR-ing
    // enabled flags.
    let mut merged: Vec<Value> = Vec::with_capacity(skills.len());
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for entry in skills.drain(..) {
        let Some(skill_id) = entry
            .get("skillId")
            .and_then(Value::as_str)
            .filter(|id| rewritten_ids.contains(*id))
            .map(str::to_string)
        else {
            merged.push(entry);
            continue;
        };
        let entry_enabled = entry
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(&existing_index) = index_by_id.get(&skill_id) {
            if entry_enabled && let Some(existing_obj) = merged[existing_index].as_object_mut() {
                existing_obj.insert("enabled".to_string(), Value::Bool(true));
            }
        } else {
            index_by_id.insert(skill_id, merged.len());
            merged.push(entry);
        }
    }
    *skills = merged;
    true
}

/// Picks a marker prefix guaranteed not to appear in any input JSON document (raw or decoded).
fn choose_unique_marker(inputs: &[&str]) -> Result<String, serde_json::Error> {
    let mut decoded = Vec::with_capacity(inputs.len());
    for text in inputs {
        let parsed: Value = serde_json::from_str(text)?;
        decoded.push(serde_json::to_string(&parsed)?);
    }
    let mut marker = "__ora_exact_num__:".to_string();
    while inputs.iter().any(|text| text.contains(&marker))
        || decoded.iter().any(|text| text.contains(&marker))
    {
        marker.insert(0, '_');
    }
    Ok(marker)
}

/// Parses a JSON document after replacing every JSON number token with a marker-prefixed string so
/// `serde_json::Value` never rounds integers beyond 64 bits or high-precision decimals.
fn parse_with_guarded_numbers(
    text: &str,
    marker: &str,
    normalize_numbers: bool,
) -> Result<Value, serde_json::Error> {
    // Validate original JSON first so syntax errors report directly from serde_json.
    let guarded = guard_json_numbers(text, marker, normalize_numbers);
    serde_json::from_str(&guarded)
}

/// Scans raw JSON text and replaces every number literal outside string literals with
/// `"<marker><token>"`.
fn guard_json_numbers(text: &str, marker: &str, normalize_numbers: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 32);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if b == b'-' || b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len()
                && matches!(bytes[i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            {
                i += 1;
            }
            let token = &text[start..i];
            out.push('"');
            out.push_str(marker);
            if normalize_numbers {
                out.push_str(&canonicalize_json_number(token));
            } else {
                out.push_str(token);
            }
            out.push('"');
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Restores `"<marker><raw_token>"` string tokens back into unquoted JSON number literals.
fn restore_guarded_numbers(serialized: &str, marker: &str) -> String {
    let prefix = format!("\"{marker}");
    let mut out = String::with_capacity(serialized.len());
    let mut rest = serialized;
    while let Some(pos) = rest.find(&prefix) {
        out.push_str(&rest[..pos]);
        let after_prefix = &rest[pos + prefix.len()..];
        if let Some(end_quote) = after_prefix.find('"') {
            out.push_str(&after_prefix[..end_quote]);
            rest = &after_prefix[end_quote + 1..];
        } else {
            out.push_str(&rest[pos..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Normalizes a valid JSON number token into an exact canonical decimal representation without
/// floating-point rounding (e.g. `-0.0` -> `0`, `1e2` -> `100`, `1.500` -> `1.5`).
fn canonicalize_json_number(token: &str) -> String {
    let (negative, rest) = match token.strip_prefix('-') {
        Some(stripped) => (true, stripped),
        None => (false, token),
    };
    let (mantissa, exp_str) = match rest.find(['e', 'E']) {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };
    let exponent: i64 = match exp_str {
        Some(raw) => match raw.parse::<i64>() {
            Ok(parsed) => parsed,
            Err(_) => return token.to_string(),
        },
        None => 0,
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    let trimmed_leading = digits.trim_start_matches('0');
    if trimmed_leading.is_empty() {
        return "0".to_string();
    }
    let trimmed_all = trimmed_leading.trim_end_matches('0');
    let trailing_zeros_removed = (trimmed_leading.len() - trimmed_all.len()) as i64;
    let scale = exponent - (frac_part.len() as i64) + trailing_zeros_removed;
    let sign = if negative { "-" } else { "" };
    let sig_len = trimmed_all.len() as i64;
    let decimal_pos = sig_len + scale;
    // Keep very large/small exponents in compact scientific notation to avoid allocating huge strings.
    if !(-32..=64).contains(&decimal_pos) {
        let mut sci = String::new();
        sci.push_str(sign);
        let mut chars = trimmed_all.chars();
        if let Some(first) = chars.next() {
            sci.push(first);
            let remaining = chars.as_str();
            if !remaining.is_empty() {
                sci.push('.');
                sci.push_str(remaining);
            }
            let sci_exp = decimal_pos - 1;
            sci.push('e');
            sci.push_str(&sci_exp.to_string());
        }
        return sci;
    }
    if scale >= 0 {
        format!("{sign}{trimmed_all}{}", "0".repeat(scale as usize))
    } else if decimal_pos > 0 {
        let split = decimal_pos as usize;
        format!("{sign}{}.{}", &trimmed_all[..split], &trimmed_all[split..])
    } else {
        format!(
            "{sign}0.{}{trimmed_all}",
            "0".repeat((-decimal_pos) as usize)
        )
    }
}

/// Collects every distinct skill reference string in the graph (including disabled bindings)
/// matching the supplied bare-name group keys (ASCII case-insensitive).
///
/// Exact bindings (`plugin:`, `local:`, known catalog IDs) and `<ns>/<id>` references are excluded.
pub fn collect_group_old_references(
    graph_json: &str,
    group_keys: &HashSet<String>,
    exact_catalog_ids: &HashSet<String>,
) -> Result<HashMap<String, Vec<String>>, serde_json::Error> {
    let mut value: Value = serde_json::from_str(graph_json)?;
    let graph = WorkflowGraph::document_graph_mut(&mut value).map_err(graph_document_error)?;
    let mut refs_by_group: HashMap<String, Vec<String>> = HashMap::new();
    let Some(nodes) = graph.get("nodes").and_then(Value::as_array) else {
        return Ok(refs_by_group);
    };
    for node in nodes {
        let Some(skills) = node
            .get("data")
            .and_then(|data| data.get("agentConfig"))
            .and_then(|config| config.get("skills"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for entry in skills {
            let Some(skill_id) = entry.get("skillId").and_then(Value::as_str) else {
                continue;
            };
            if let Some(group_key) = bare_name_group_key(skill_id, exact_catalog_ids)
                && group_keys.contains(&group_key)
            {
                let bucket = refs_by_group.entry(group_key).or_default();
                if !bucket.iter().any(|existing| existing == skill_id) {
                    bucket.push(skill_id.to_string());
                }
            }
        }
    }
    Ok(refs_by_group)
}

/// Preserves the public JSON-error contract while reporting invalid graph document envelopes.
fn graph_document_error(error: crate::GraphError) -> serde_json::Error {
    serde_json::Error::io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// Returns the ASCII-lowercased bare-name group key when `skill_id` falls into the bare-name or
/// historical `ns:name` matching branch, or `None` for exact bindings and `<ns>/<id>` references.
pub fn bare_name_group_key(skill_id: &str, exact_catalog_ids: &HashSet<String>) -> Option<String> {
    if skill_id.trim().is_empty()
        || exact_catalog_ids.contains(skill_id)
        || skill_id.starts_with("plugin:")
        || skill_id.starts_with("local:")
    {
        return None;
    }
    let plugin_reference = !skill_id.contains(':') && skill_id.matches('/').count() == 1;
    if plugin_reference {
        return None;
    }
    let candidate = skill_id.rsplit(':').next().unwrap_or(skill_id);
    Some(candidate.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn graphs_equal_ignores_top_level_viewport_formatting_and_key_order() {
        let draft = r#"{
            "viewport": { "x": 120, "y": -40, "zoom": 1.25 },
            "edges": [],
            "nodes": [{ "id": "start", "data": { "limit": 9007199254740993 } }]
        }"#;
        let published = r#"{"nodes":[{"data":{"limit":9007199254740993},"id":"start"}],"edges":[],"viewport":{"x":0,"y":0,"zoom":1}}"#;
        assert_eq!(
            graphs_equal_ignoring_viewport(draft, published).unwrap(),
            true
        );
    }

    #[test]
    fn graphs_equal_distinguishes_integers_beyond_64_bits_and_high_precision_decimals() {
        let left = r#"{"nodes":[{"big":184467440737095516159991,"prec":0.123456789012345678901}],"edges":[]}"#;
        let right = r#"{"nodes":[{"big":184467440737095516159992,"prec":0.123456789012345678901}],"edges":[]}"#;
        assert_eq!(graphs_equal_ignoring_viewport(left, right).unwrap(), false);

        let right_prec = r#"{"nodes":[{"big":184467440737095516159991,"prec":0.123456789012345678902}],"edges":[]}"#;
        assert_eq!(
            graphs_equal_ignoring_viewport(left, right_prec).unwrap(),
            false
        );
    }

    #[test]
    fn rewrite_preserves_exact_numbers_and_merges_duplicate_bindings() {
        let graph = r#"{"viewport":{"x":12,"y":34,"zoom":1.5},"nodes":[{"id":"agent-1","data":{"huge":184467440737095516159991,"prec":0.123456789012345678901,"agentConfig":{"skills":[{"skillId":"review","enabled":false},{"skillId":"legacy:Review","enabled":true},{"skillId":"other/ns","enabled":true},{"skillId":"other/ns","enabled":false,"meta":"preserved"}]}}}],"edges":[]}"#;
        let replacements = vec![
            ("review".to_string(), "local:review".to_string()),
            ("legacy:Review".to_string(), "local:review".to_string()),
        ];
        let (rewritten, changed) = rewrite_graph_skill_references(graph, &replacements).unwrap();
        assert!(changed);
        assert!(rewritten.contains("184467440737095516159991"));
        assert!(rewritten.contains("0.123456789012345678901"));
        let parsed: Value = serde_json::from_str(&rewritten).unwrap();
        let skills = parsed["nodes"][0]["data"]["agentConfig"]["skills"]
            .as_array()
            .unwrap();
        assert_eq!(skills.len(), 3);
        assert_eq!(skills[0]["skillId"], "local:review");
        assert_eq!(skills[0]["enabled"], true);
        assert_eq!(
            skills[1],
            serde_json::json!({"skillId":"other/ns","enabled":true})
        );
        assert_eq!(
            skills[2],
            serde_json::json!({"skillId":"other/ns","enabled":false,"meta":"preserved"})
        );
    }

    #[test]
    fn collect_group_old_references_includes_disabled_variants_and_excludes_exact_or_ns_id() {
        let graph = r#"{"nodes":[{"id":"n1","data":{"agentConfig":{"skills":[{"skillId":"Review","enabled":false},{"skillId":"legacy:review","enabled":true},{"skillId":"local:review","enabled":true},{"skillId":"plugin:p/a:review","enabled":true},{"skillId":"official/review","enabled":true}]}}}],"edges":[]}"#;
        let groups = HashSet::from(["review".to_string()]);
        let exact = HashSet::new();
        let collected = collect_group_old_references(graph, &groups, &exact).unwrap();
        assert_eq!(
            collected.get("review"),
            Some(&vec!["Review".to_string(), "legacy:review".to_string()])
        );
    }
    #[test]
    fn rewrite_v3_document_preserves_the_envelope_and_exact_numeric_values() {
        let document = r#"{"schemaVersion":3,"metadata":{"prec":0.123456789012345678901},"graph":{"nodes":[{"id":"a","data":{"agentConfig":{"skills":[{"skillId":"Review","enabled":true},{"skillId":"legacy:review","enabled":false}]},"huge":184467440737095516159991}}],"edges":[]}}"#;
        let replacements = vec![
            ("Review".into(), "local:review".into()),
            ("legacy:review".into(), "local:review".into()),
        ];
        let (rewritten, changed) = rewrite_graph_skill_references(document, &replacements).unwrap();
        assert!(changed);
        assert!(rewritten.contains("184467440737095516159991"));
        assert!(rewritten.contains("0.123456789012345678901"));
        let parsed: Value = serde_json::from_str(&rewritten).unwrap();
        assert_eq!(parsed["schemaVersion"], 3);
        assert!(parsed.get("nodes").is_none());
        assert_eq!(
            parsed["graph"]["nodes"][0]["data"]["agentConfig"]["skills"],
            serde_json::json!([{"skillId":"local:review","enabled":true}])
        );
    }

    #[test]
    fn collect_v3_document_references_from_inner_graph() {
        let document = r#"{"schemaVersion":3,"graph":{"nodes":[{"id":"a","data":{"agentConfig":{"skills":[{"skillId":"Review","enabled":true},{"skillId":"legacy:review","enabled":false},{"skillId":"local:review","enabled":true}]}}}],"edges":[]}}"#;
        let collected = collect_group_old_references(
            document,
            &HashSet::from(["review".to_string()]),
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(
            collected.get("review"),
            Some(&vec!["Review".to_string(), "legacy:review".to_string()])
        );
    }
}
