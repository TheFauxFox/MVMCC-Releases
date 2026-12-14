//! Saved session loading and field parsing.

use serde_json::Value;

use crate::{string_field, AuthError, REDACTED};

#[derive(Clone)]
pub struct SavedSession {
    pub name: String,
    pub id: [u8; 16],
    pub access_token: String,
    pub private_key_pem: String,
    pub certificate: Vec<u8>,
    /// The key's certificate in 1.19's form. Empty in sign-ins saved without it.
    pub certificate_v1: Vec<u8>,
    pub expires_ms: i64,
}

// By hand, so a `{:?}` never puts the token or key in a log.
impl std::fmt::Debug for SavedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedSession")
            .field("name", &self.name)
            .field("id", &self.id)
            .field("access_token", &REDACTED)
            .field("private_key_pem", &REDACTED)
            .field("expires_ms", &self.expires_ms)
            .finish_non_exhaustive()
    }
}

/// Reads a plaintext session file. Frontends that keep the file encrypted decrypt it
/// themselves and call [`session_from_json`].
pub fn load_session(path: &str) -> Result<SavedSession, AuthError> {
    let text = std::fs::read_to_string(path).map_err(|err| AuthError::Message(err.to_string()))?;
    let json: Value =
        serde_json::from_str(&text).map_err(|err| AuthError::Message(err.to_string()))?;
    session_from_json(&json)
}

/// Builds a session from the same JSON object `load_session` reads from disk.
pub fn session_from_json(json: &Value) -> Result<SavedSession, AuthError> {
    let signature = string_field(json, "public_key_signature_v2")?;
    Ok(SavedSession {
        name: string_field(json, "name")?,
        id: parse_uuid(&string_field(json, "id")?)?,
        access_token: string_field(json, "access_token")?,
        private_key_pem: string_field(json, "private_key")?,
        certificate: base64_decode(&signature)?,
        certificate_v1: match json.get("public_key_signature").and_then(Value::as_str) {
            Some(signature) => base64_decode(signature)?,
            None => Vec::new(),
        },
        expires_ms: epoch_millis(&string_field(json, "expires_at")?)?,
    })
}

fn parse_uuid(text: &str) -> Result<[u8; 16], AuthError> {
    let hex: String = text.chars().filter(|ch| *ch != '-').collect();
    if hex.len() != 32 {
        return Err(AuthError::Message(
            "profile id must be 32 hex characters".into(),
        ));
    }
    let mut out = [0u8; 16];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| AuthError::Message("profile id is not hex".into()))?;
    }
    Ok(out)
}

fn base64_decode(text: &str) -> Result<Vec<u8>, AuthError> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| AuthError::Message("bad base64".into()))
}

fn epoch_millis(iso: &str) -> Result<i64, AuthError> {
    let iso = iso.trim().trim_end_matches('Z');
    let (date, time) = iso
        .split_once('T')
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let mut date_parts = date.split('-');
    let year = date_parts
        .next()
        .and_then(|part| part.parse::<i32>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let month = date_parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let day = date_parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let (clock, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let mut clock_parts = clock.split(':');
    let hour = clock_parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let minute = clock_parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let second = clock_parts
        .next()
        .and_then(|part| part.parse::<i64>().ok())
        .ok_or_else(|| AuthError::Message("expiry is not an instant".into()))?;
    let millis: i64 = fraction
        .chars()
        .take(3)
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    // Bounded, so the arithmetic below cannot overflow and day 0 cannot underflow.
    if !(0..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return Err(AuthError::Message("expiry is not an instant".into()));
    }
    let days = days_from_civil(year, month, day);
    Ok(days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis)
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = (year - era * 400) as u64;
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) as u64 + 2) / 5 + day as u64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era as i64 * 146097 + day_of_era as i64 - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_from_json_reads_the_saved_fields() {
        let json = serde_json::json!({
            "name": "Mvmcc",
            "id": "a521fdba-1d6c-3812-b364-41fd7df928ca",
            "access_token": "token",
            "private_key": concat!("-----BEGIN PRIVATE ", "KEY-----"),
            "public_key_signature_v2": "AQID",
            "expires_at": "1970-01-01T00:00:01Z",
        });
        let session = session_from_json(&json).unwrap();
        assert_eq!(session.name, "Mvmcc");
        assert_eq!(session.id[0], 0xa5);
        assert_eq!(session.certificate, vec![1, 2, 3]);
        assert!(session.certificate_v1.is_empty());
        let mut with_v1 = json.clone();
        with_v1["public_key_signature"] = "BAU=".into();
        assert_eq!(
            session_from_json(&with_v1).unwrap().certificate_v1,
            vec![4, 5]
        );
        assert_eq!(session.expires_ms, 1000);

        let mut missing = json;
        missing.as_object_mut().unwrap().remove("access_token");
        assert!(session_from_json(&missing).is_err());
    }

    #[test]
    fn base64_is_strict() {
        assert_eq!(base64_decode("AQID").unwrap(), vec![1, 2, 3]);
        assert_eq!(base64_decode("BAU=").unwrap(), vec![4, 5]);
        assert!(base64_decode("AQ==AQID").is_err());
        assert!(base64_decode("AQI").is_err());
    }

    #[test]
    fn absurd_dates_are_errors_not_panics_or_wraps() {
        for iso in [
            "2026-12-00T00:00:00Z",
            "2026-00-01T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-12-32T00:00:00Z",
            "99999999-01-01T00:00:00Z",
            "-5-01-01T00:00:00Z",
            "2026-12-01T9223372036854775807:00:00Z",
            "2026-12-01T00:61:00Z",
            "2026-12-01T-1:00:00Z",
        ] {
            assert!(epoch_millis(iso).is_err(), "{iso}");
        }
        assert!(epoch_millis("9999-12-31T23:59:59Z").is_ok());
    }

    #[test]
    fn epoch_millis_matches_unix_and_truncates_nanos() {
        assert_eq!(epoch_millis("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(
            epoch_millis("2026-12-02T23:02:56.186876461Z").unwrap(),
            epoch_millis("2026-12-02T23:02:56.186Z").unwrap()
        );
    }
}
