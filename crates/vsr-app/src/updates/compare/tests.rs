use super::{Comparison, Expected, Verdict};
use sha2::{Digest, Sha256};
use std::fs;

fn expected(data: &[u8]) -> Expected {
    Expected {
        name: "vsr-app".into(),
        size: data.len() as u64,
        digest: format!("{:x}", Sha256::digest(data)),
    }
}

#[test]
fn comparing_bytes_is_read_only_cancellable_and_rejects_replaced_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = vec![b'a'; 150_000];
    let expected = expected(&data);
    let path = dir.path().join(&expected.name);
    fs::write(&path, &data).unwrap();
    let mut progress = vec![];
    assert_eq!(
        expected.check(&path, |n| {
            progress.push(n);
            true
        }),
        Verdict::Matched
    );
    assert_eq!(progress.first(), Some(&0));
    assert_eq!(progress.last(), Some(&150_000));
    assert!(progress.len() >= 4 && progress.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(expected.check(&path, |n| n == 0), Verdict::Cancelled);
    assert_eq!(fs::read(&path).unwrap(), data);
    assert_eq!(expected.check(&dir.path().join("another"), |_| true), Verdict::WrongFile);
    data[131_071] = b'b';
    fs::write(&path, &data).unwrap();
    assert_eq!(expected.check(&path, |_| true), Verdict::Mismatch);
    fs::write(&path, &data[1..]).unwrap();
    assert_eq!(expected.check(&path, |_| true), Verdict::Mismatch);
    fs::remove_file(&path).unwrap();
    assert_eq!(expected.check(&path, |_| true), Verdict::Unreadable);
    #[cfg(unix)]
    {
        let other = dir.path().join("other");
        fs::write(&other, b"not a package").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert_eq!(expected.check(&path, |_| true), Verdict::Unreadable);
        assert_eq!(fs::read(other).unwrap(), b"not a package");
    }
}

#[test]
fn cancelled_comparison_drops_late_results_and_a_worker_exit_cannot_match() {
    let (tx, result) = tokio::sync::oneshot::channel();
    let mut check = Comparison::Reading { result, read: Default::default() };
    check.poll();
    assert!(matches!(check, Comparison::Reading { .. }));
    drop(check);
    assert!(tx.is_closed());
    assert!(tx.send(Verdict::Matched).is_err());
    let (tx, result) = tokio::sync::oneshot::channel();
    let mut check = Comparison::Reading { result, read: Default::default() };
    drop(tx);
    check.poll();
    assert!(matches!(check, Comparison::Complete(Verdict::Unreadable)));
}
