/// Token Monitor's tokscale fork keyed Proma journals as
/// `<file stem>@<12 lowercase hex root namespace>`. Those rows stay stored but
/// are never replayed after upstream Proma keys the same usage by real ids.
pub fn is_fork_era_proma_session(client: &str, session_id: &str) -> bool {
    if client != "proma" {
        return false;
    }
    let Some((stem, suffix)) = session_id.rsplit_once('@') else {
        return false;
    };
    !stem.is_empty()
        && !stem.contains('@')
        && suffix.len() == 12
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_ids_are_recognized_exactly() {
        assert!(is_fork_era_proma_session("proma", "stem@0123456789ab"));
        assert!(is_fork_era_proma_session("proma", "a-b/c-d@abcdef012345"));
        for session_id in [
            "8a6f3c2e-4b1d-4e8a-9c7f-1d2e3f4a5b6c",
            "tm-contract",
            "a@b@0123456789ab",
            "stem@0123456789AB",
            "stem@0123456789a",
            "stem@0123456789abc",
            "@0123456789ab",
            "",
        ] {
            assert!(
                !is_fork_era_proma_session("proma", session_id),
                "{session_id}"
            );
        }
        assert!(!is_fork_era_proma_session("claude", "stem@0123456789ab"));
    }
}
