use std::fs;
use vsr_workspace::{
    check_external_modification, read_file_locked, read_modify_write_locked, FileSnapshot,
};

#[test]
fn oversized_document_refuses_content_reads_but_can_track_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("large");
    fs::File::create(&path)
        .unwrap()
        .set_len(vsr_workspace::snapshot::MAX_DOCUMENT_BYTES + 1)
        .unwrap();
    assert!(FileSnapshot::read(&path).is_err());
    assert!(read_file_locked(&path).is_err());
    assert!(read_modify_write_locked(&path, |_| panic!("unexpected mutation")).is_err());
    let snap = FileSnapshot::capture(&path).unwrap();
    assert_eq!(
        check_external_modification(&path, &snap).unwrap(),
        vsr_workspace::ExternalChangeStatus::Unchanged
    );
}

#[cfg(unix)]
#[test]
fn snapshot_and_locked_read_reject_special_files_and_links() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("entry");
    let target = tmp.path().join("target");
    fs::write(&target, "contents").unwrap();
    let snap = FileSnapshot::capture(&target).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let reject = || {
        assert!(FileSnapshot::read(&path).is_err());
        assert!(FileSnapshot::capture(&path).is_err());
        assert!(check_external_modification(&path, &snap).is_err());
        assert!(read_file_locked(&path).is_err());
        assert!(read_modify_write_locked(&path, |_| panic!("unexpected mutation")).is_err());
    };
    reject();
    fs::remove_file(&path).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
    reject();
}
