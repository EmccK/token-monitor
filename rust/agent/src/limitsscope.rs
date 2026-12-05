//! Port of the identity and scope helpers shared by `limits/runtime.js` and
//! `limits/accountScope.js`: stable per-lane identity keys, the account
//! descriptor precedence, credential digests and scope matching.
//!
//! Credentials only ever leave the probe input as a SHA-256 digest fragment;
//! the raw secret never enters lane state, snapshots or events.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

fn clean(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn field_value(value: &Value, name: &str) -> Value {
    object(value)
        .and_then(|map| map.get(name).cloned())
        .unwrap_or(Value::Null)
}

/// `accountIdentityField` — camelCase wire fields first, then the flat
/// lowercase aliases credential-only scopes and provider rows both use.
pub fn account_identity_field(value: &Value, name: &str) -> Value {
    let read = |key: &str| field_value(value, key);
    match name {
        "accountKey" => read("accountKey"),
        "id" => {
            let account_id = read("accountId");
            if !clean(&account_id).is_empty() {
                return account_id;
            }
            let managed = read("managedAccountId");
            if !clean(&managed).is_empty() {
                return managed;
            }
            read("id")
        }
        "email" => {
            let account_email = read("accountEmail");
            if !clean(&account_email).is_empty() {
                return account_email;
            }
            read("email")
        }
        "name" => {
            let account_name = read("accountName");
            if !clean(&account_name).is_empty() {
                return account_name;
            }
            read("name")
        }
        "label" => read("accountLabel"),
        _ => Value::Null,
    }
}

pub struct AccountDescriptor {
    pub name: String,
    pub value: String,
    pub part: String,
}

/// Priority is fixed — key, id, email, name, label — so the strongest identity
/// survives contact edits.
pub fn account_identity_descriptor(value: &Value) -> Option<AccountDescriptor> {
    for name in ["accountKey", "id", "email", "name", "label"] {
        let normalized = clean(&account_identity_field(value, name)).to_lowercase();
        if !normalized.is_empty() {
            return Some(AccountDescriptor {
                name: String::from(name),
                part: format!("{name}:{normalized}"),
                value: normalized,
            });
        }
    }
    None
}

pub fn account_identity_part(value: &Value) -> String {
    account_identity_descriptor(value)
        .map(|descriptor| descriptor.part)
        .unwrap_or_default()
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The descriptor of a credential-only scope carries a digest, never the
/// secret itself.
pub fn private_credential_digest(provider: &str, value: &str) -> String {
    let input = format!("{provider}\0{value}");
    sha256_hex(&input)[..24].to_string()
}

pub fn credential_identity_part(provider: &str, value: &Value) -> String {
    let Some(map) = object(value) else {
        return String::new();
    };
    for key in [
        "credential",
        "token",
        "apiKey",
        "cookie",
        "accessToken",
        "refreshToken",
    ] {
        let raw = map.get(key).map(clean).unwrap_or_default();
        if !raw.is_empty() {
            return format!("private:{}", private_credential_digest(provider, &raw));
        }
    }
    String::new()
}

pub fn provider_id(value: &Value) -> String {
    clean(value).to_lowercase()
}

pub fn normalized_scope(scope: Option<&Value>) -> Value {
    let provider = scope
        .map(|s| provider_id(&field_value(s, "provider")))
        .unwrap_or_default();
    let Some(scope) = scope.and_then(object) else {
        let mut out = Map::new();
        out.insert(String::from("provider"), Value::String(provider));
        return Value::Object(out);
    };
    // Anonymous muses are account-less partitions, not accounts: keying them
    // by any residual source details would scatter one quota across lanes.
    if provider == "muse"
        && clean(&field_value(&Value::Object(scope.clone()), "accountKey")).is_empty()
    {
        let mut out = Map::new();
        out.insert(String::from("provider"), Value::String(provider));
        return Value::Object(out);
    }
    let mut out = scope.clone();
    out.insert(String::from("provider"), Value::String(provider));
    Value::Object(out)
}

fn alibaba_variant_identity_part(scope_or_row: &Value) -> String {
    if provider_id(&field_value(scope_or_row, "provider")) != "alibaba" {
        return String::new();
    }
    let region = clean(&field_value(scope_or_row, "region")).to_lowercase();
    if region.is_empty() {
        String::new()
    } else {
        format!(":region:{region}")
    }
}

/// Lane identity for a refresh scope: an account scope keys per account, a
/// bare `{provider}` scope keys the provider-wide identity. Scope keys are
/// runtime-internal and never published.
pub fn scope_identity_key(scope: &Value) -> String {
    let provider = provider_id(&field_value(scope, "provider"));
    let identity = {
        let account = account_identity_part(scope);
        if !account.is_empty() {
            account
        } else {
            credential_identity_part(&provider, scope)
        }
    };
    if identity.is_empty() {
        format!("{provider}:*")
    } else {
        format!(
            "{provider}:{identity}{}",
            alibaba_variant_identity_part(scope)
        )
    }
}

pub fn is_account_scope(scope: &Value) -> bool {
    let provider = provider_id(&field_value(scope, "provider"));
    !account_identity_part(scope).is_empty()
        || !credential_identity_part(&provider, scope).is_empty()
}

/// Row identities follow the published row's own fields — never credentials,
/// which rows do not carry. Muse anonymous partitions key by source.
pub fn row_identity_key(row: &Value) -> String {
    let provider = provider_id(&field_value(row, "provider"));
    if provider == "muse"
        && !clean(&field_value(row, "source")).is_empty()
        && clean(&field_value(row, "accountKey")).is_empty()
    {
        return format!(
            "{provider}:source:{}{}",
            clean(&field_value(row, "source")),
            alibaba_variant_identity_part(row)
        );
    }
    let identity = account_identity_part(row);
    if identity.is_empty() {
        format!("{provider}:*")
    } else {
        format!(
            "{provider}:{identity}{}",
            alibaba_variant_identity_part(row)
        )
    }
}

/// `rowMatchesScope` from `accountScope.js`: same-field identity match; an
/// Alibaba scope pinned to a region only matches rows of that region.
pub fn row_matches_scope(row: &Value, scope: &Value) -> bool {
    let Some(descriptor) = account_identity_descriptor(scope) else {
        return false;
    };
    let value = clean(&account_identity_field(row, &descriptor.name)).to_lowercase();
    if value != descriptor.value {
        return false;
    }
    if provider_id(&field_value(scope, "provider")) != "alibaba" {
        return true;
    }
    let scope_region = clean(&field_value(scope, "region"));
    if scope_region.is_empty() {
        return true;
    }
    clean(&field_value(row, "region")).to_lowercase() == scope_region.to_lowercase()
}

/// Strong identity used by the reset/urgency scope filters: anything beyond a
/// bare provider scope narrows the refresh.
pub fn scope_has_strong_identity(scope: &Value) -> bool {
    let provider = provider_id(&field_value(scope, "provider"));
    is_account_scope(scope)
        || !clean(&field_value(scope, "source")).is_empty()
        || !clean(&field_value(scope, "sourceDetail")).is_empty()
        || (provider == "alibaba" && !clean(&field_value(scope, "region")).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn descriptor_priority_prefers_key_then_id_email_name_label() {
        let row = json!({
            "accountKey": "sha256:abc",
            "accountId": "id-1",
            "accountEmail": "A@Example.com",
            "accountName": "Name",
            "accountLabel": "Label"
        });
        let descriptor = account_identity_descriptor(&row).unwrap();
        assert_eq!(descriptor.name, "accountKey");
        assert_eq!(descriptor.part, "accountKey:sha256:abc");
        let email_only = json!({ "accountEmail": "A@Example.com" });
        assert_eq!(
            account_identity_descriptor(&email_only).unwrap().part,
            "email:a@example.com"
        );
    }

    #[test]
    fn credential_scopes_never_expose_the_secret_in_keys() {
        let scope = json!({ "provider": "Claude", "cookie": "sk-secret-value" });
        let key = scope_identity_key(&scope);
        assert!(key.starts_with("claude:private:"), "{key}");
        assert!(!key.contains("sk-secret-value"));
        assert!(!key.contains("cookie"));
    }

    #[test]
    fn anonymous_muse_scope_collapses_to_provider_wide() {
        let scope = normalized_scope(Some(&json!({
            "provider": "Muse",
            "source": "menuBar",
            "extra": "detail"
        })));
        assert_eq!(scope, json!({ "provider": "muse" }));
        // An account-keyed muse keeps its full scope.
        let keyed = normalized_scope(Some(&json!({
            "provider": "Muse",
            "accountKey": "k",
            "source": "menuBar"
        })));
        assert_eq!(keyed["source"], Value::String(String::from("menuBar")));
    }

    #[test]
    fn muse_rows_key_by_source_when_accountless() {
        assert_eq!(
            row_identity_key(&json!({ "provider": "muse", "source": "menuBar" })),
            "muse:source:menuBar"
        );
        assert_eq!(
            row_identity_key(
                &json!({ "provider": "muse", "source": "menuBar", "accountKey": "k" })
            ),
            "muse:accountKey:k"
        );
    }

    #[test]
    fn alibaba_region_joins_identity_and_matching() {
        let row = json!({ "provider": "alibaba", "accountKey": "k", "region": "intl" });
        assert_eq!(row_identity_key(&row), "alibaba:accountKey:k:region:intl");
        let scope = json!({ "provider": "alibaba", "accountKey": "K", "region": "INTL" });
        assert!(row_matches_scope(&row, &scope));
        let other = json!({ "provider": "alibaba", "accountKey": "K", "region": "cn" });
        assert!(!row_matches_scope(&row, &other));
    }

    #[test]
    fn row_matching_uses_the_same_identity_field() {
        let scope = json!({ "provider": "claude", "accountEmail": "A@Example.com" });
        let row = json!({ "provider": "claude", "email": "a@example.com" });
        assert!(row_matches_scope(&row, &scope));
        let mismatch = json!({ "provider": "claude", "email": "b@example.com" });
        assert!(!row_matches_scope(&mismatch, &scope));
    }
}
