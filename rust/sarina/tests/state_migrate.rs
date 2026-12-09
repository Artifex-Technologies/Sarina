//! session-migrate's backup is a new file or none: never written through a link at its name (not Go's behaviour;
//! docs/RUST_PORT.md "Differences from Go"). Made-up session folders.

mod common;

use std::os::unix::fs::PermissionsExt;

use common::{names, Top};
use sarina::session::save::migrate_dir;

fn retired_session() -> Vec<u8> {
    let cases = common::cases("save");
    let docs = &cases.iter().find(|c| c["fn"] == "docs").unwrap()["in"];
    common::bytes(&docs["retired"])
}

#[test]
fn migrate_never_writes_the_backup_through_a_link() {
    let top = Top::new("migrate");
    let raw = retired_session();
    let getenv = |_: &str| String::new();

    // a link to nothing at the backup's name: Go's stat said "no backup yet" and the write made the link's target
    let dir = top.dir("dangling");
    let planted = top.0.join("home/.sarina/policy.json");
    std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
    std::fs::write(dir.join("x.json"), &raw).unwrap();
    std::os::unix::fs::symlink(&planted, dir.join("x.json.bak")).unwrap();
    let (r, err) = migrate_dir(dir.to_str().unwrap(), false, &getenv);
    assert_eq!(err, None);
    assert!(std::fs::symlink_metadata(&planted).is_err(), "the link's target was made");
    assert_eq!(std::fs::read(dir.join("x.json")).unwrap(), raw, "the session is left as it was: no backup could be kept");
    assert_eq!((r.changed, r.failed.len()), (0, 1), "{r:?}");
    assert!(
        r.failed[0].starts_with("x.json: ")
            && r.failed[0].ends_with("x.json.bak is a link that leads nowhere; no backup can be kept there")
    );
    assert_eq!(names(&dir), ["x.json", "x.json.bak"]);
    // a dry run reports the file as one it would change, and touches nothing
    let (r, _) = migrate_dir(dir.to_str().unwrap(), true, &getenv);
    assert_eq!((r.changed, r.failed.len()), (1, 0));

    // a link to a file that exists: as a backup that exists, it is kept as it is, and the session is migrated
    let dir = top.dir("linked");
    let other = top.write("elsewhere.txt", "someone else's file");
    std::fs::write(dir.join("x.json"), &raw).unwrap();
    std::os::unix::fs::symlink(&other, dir.join("x.json.bak")).unwrap();
    let (r, err) = migrate_dir(dir.to_str().unwrap(), false, &getenv);
    assert_eq!((err, r.changed, r.failed.len()), (None, 1, 0), "{r:?}");
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "someone else's file");
    assert_ne!(std::fs::read(dir.join("x.json")).unwrap(), raw);

    // no backup yet: it is made, with the session's old bytes, for the owner alone
    let dir = top.dir("plain");
    std::fs::write(dir.join("x.json"), &raw).unwrap();
    let (r, _) = migrate_dir(dir.to_str().unwrap(), false, &getenv);
    assert_eq!((r.changed, r.failed.len()), (1, 0));
    assert_eq!(std::fs::read(dir.join("x.json.bak")).unwrap(), raw);
    assert_eq!(std::fs::metadata(dir.join("x.json.bak")).unwrap().permissions().mode() & 0o777, 0o600);
}
