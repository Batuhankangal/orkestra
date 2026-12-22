//! INT-007 karar 3: the old `permissions.mode` values move to the new names once, with the
//! change in the history; a second start changes nothing. Expected before running:
//! denetimli → sorar, duzenleme-serbest → sorar (project scope), otomatik → kritik (session
//! scope), tam → tam (unchanged, no history row); the history holds three rows by
//! `system:migration`; the second start adds none.

use orkestra_core::CoreBuilder;
use serde_json::json;

#[test]
fn old_levels_move_once_and_the_history_says_so() {
    let home = std::env::temp_dir().join(format!("orkestra-test-goc-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&home).unwrap();
    {
        let core = CoreBuilder::new(&home).unwrap().build();
        for (scope, old) in [("", "denetimli"), ("proje-1", "duzenleme-serbest"), ("t:7", "otomatik"), ("proje-2", "tam")] {
            core.store.setting_write("permissions.mode", scope, Some(&json!(old)), "user:cli", "2026-12-01T00:00:00Z", None).unwrap();
        }
    }
    let history = |core: &orkestra_core::Core| -> i64 {
        core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM settings_changes WHERE key = 'permissions.mode' AND actor = 'system:migration'", [], |r| r.get(0))).unwrap()
    };
    let read = |core: &orkestra_core::Core, scope: &str| core.store.setting_value("permissions.mode", scope).unwrap();
    {
        let core = CoreBuilder::new(&home).unwrap().build();
        assert_eq!(read(&core, ""), Some(json!("sorar")));
        assert_eq!(read(&core, "proje-1"), Some(json!("sorar")));
        assert_eq!(read(&core, "t:7"), Some(json!("kritik")));
        assert_eq!(read(&core, "proje-2"), Some(json!("tam")));
        assert_eq!(history(&core), 3);
    }
    let core = CoreBuilder::new(&home).unwrap().build();
    assert_eq!(history(&core), 3, "the second start must not migrate again");
    assert_eq!(read(&core, ""), Some(json!("sorar")));
    drop(core);
    let _ = std::fs::remove_dir_all(&home);
}
