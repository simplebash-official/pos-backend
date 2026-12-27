//! Helpers shared by the cloud (`derived_mongo`) and device (`derived_sqlite`) recomputation.

/// Parses an RFC 3339 timestamp string into epoch milliseconds (0 if malformed).
#[must_use]
pub(crate) fn parse_rfc3339_ms(raw: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::parse_rfc3339_ms;

    #[test]
    fn parse_rfc3339_ms_handles_z_and_offset_uniformly() {
        let z = parse_rfc3339_ms("2026-11-11T10:00:00.500Z");
        let off = parse_rfc3339_ms("2026-11-11T10:00:00.500+00:00");
        assert_eq!(z, off);
        assert!(
            parse_rfc3339_ms("2026-11-11T10:00:00.123+00:00")
                > parse_rfc3339_ms("2026-11-11T10:00:00Z")
        );
    }
}
