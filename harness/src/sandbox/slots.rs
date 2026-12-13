//! Slots for agents that run at the same time.
//!
//! Slot N runs its agent as container user 10001 + N, which is a different
//! host sub-UID for each slot, so an agent that escaped its container can't
//! read another's files or signal its processes. Each slot has its own
//! writable folder and its own copy of the source, because a copy belongs
//! to one user: slot 0 uses the snapshot itself, slot N > 0 uses
//! `SNAPSHOT-u<uid>`, made by `scripts/sandbox/snapshot.sh`.

use std::fs;
use std::path::{Path, PathBuf};

use super::AGENT_UID;

/// The most agents at once.
pub const MAX_SLOTS: u32 = 4;

/// One slot's user and folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub number: u32,
    /// The agent's user and group inside the container.
    pub uid: u32,
    /// The slot's lock and writable layers.
    pub dir: PathBuf,
    /// The slot's own copy of the task's source.
    pub source: PathBuf,
}

impl Slot {
    /// The slot `number` for a task whose source snapshot is `source`.
    ///
    /// # Errors
    ///
    /// Returns a message for a number past [`MAX_SLOTS`].
    pub fn new(number: u32, dir: &Path, source: &Path) -> Result<Self, String> {
        let uid = uid(number)?;
        Ok(Self {
            number,
            uid,
            dir: dir.to_owned(),
            source: source_copy(source, uid)?,
        })
    }
}

/// The container user for slot `number`.
///
/// # Errors
///
/// Returns a message for a number past [`MAX_SLOTS`].
pub fn uid(number: u32) -> Result<u32, String> {
    if number >= MAX_SLOTS {
        return Err(format!(
            "slot {number} doesn't exist; slots are 0 to {}",
            MAX_SLOTS - 1
        ));
    }
    Ok(AGENT_UID + number)
}

/// The copy of `source` that belongs to `uid`.
///
/// # Errors
///
/// Returns a message for a source with no final name, such as `/`.
pub fn source_copy(source: &Path, uid: u32) -> Result<PathBuf, String> {
    if uid == AGENT_UID {
        return Ok(source.to_owned());
    }
    let name = source
        .file_name()
        .ok_or_else(|| format!("source {} has no folder name", source.display()))?;
    let mut copy = name.to_owned();
    copy.push(format!("-u{uid}"));
    Ok(source.with_file_name(copy))
}

/// Checks that no two slots share a number, a user, a writable folder or a
/// source copy, and that no writable folder lies inside or around another
/// slot's folder or any source. The folders must exist.
///
/// # Errors
///
/// Returns a message naming the first clash found.
pub fn check_separate(slots: &[Slot]) -> Result<(), String> {
    let mut seen: Vec<(&Slot, PathBuf, PathBuf)> = Vec::new();
    for slot in slots {
        uid(slot.number)?;
        if slot.uid != AGENT_UID + slot.number {
            return Err(format!(
                "slot {} must use user {}, not {}",
                slot.number,
                AGENT_UID + slot.number,
                slot.uid
            ));
        }
        let dir = canonical(&slot.dir)?;
        let source = canonical(&slot.source)?;
        if overlaps(&dir, &source) {
            return Err(format!(
                "slot {}'s folder {} overlaps its source {}",
                slot.number,
                dir.display(),
                source.display()
            ));
        }
        for (other, other_dir, other_source) in &seen {
            let clash = if other.number == slot.number {
                Some("number")
            } else if other.uid == slot.uid {
                Some("user")
            } else if overlaps(other_dir, &dir) {
                Some("folder")
            } else if other_source == &source {
                Some("source copy")
            } else if overlaps(other_source, &dir) || overlaps(&source, other_dir) {
                Some("folder and source")
            } else {
                None
            };
            if let Some(what) = clash {
                return Err(format!(
                    "slots {} and {} share a {what}",
                    other.number, slot.number
                ));
            }
        }
        seen.push((slot, dir, source));
    }
    Ok(())
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|e| format!("cannot open {}: {e}", path.display()))
}

/// Whether one path is the other or lies inside it.
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scratch;

    fn slots(scratch: &Scratch, n: u32) -> Vec<Slot> {
        let snap = scratch.path().join("snap/abc");
        (0..n)
            .map(|i| {
                let dir = scratch.path().join(format!("upper/{i}"));
                fs::create_dir_all(&dir).unwrap();
                let slot = Slot::new(i, &dir, &snap).unwrap();
                fs::create_dir_all(&slot.source).unwrap();
                slot
            })
            .collect()
    }

    #[test]
    fn slots_get_their_own_user_and_source_copy() {
        let snap = Path::new("/q/snap/abc");
        let first = Slot::new(0, Path::new("/q/upper/0"), snap).unwrap();
        assert_eq!((first.uid, first.source.as_path()), (10001, snap));
        let last = Slot::new(3, Path::new("/q/upper/3"), snap).unwrap();
        assert_eq!(last.uid, 10004);
        assert_eq!(last.source, Path::new("/q/snap/abc-u10004"));
    }

    #[test]
    fn refuses_a_slot_past_the_last() {
        let err = Slot::new(MAX_SLOTS, Path::new("/q/upper/4"), Path::new("/q/snap/abc"));
        assert!(err.unwrap_err().contains("slots are 0 to 3"));
        assert!(source_copy(Path::new("/"), 10002).is_err());
    }

    #[test]
    fn accepts_four_separate_slots() {
        let scratch = Scratch::new();
        check_separate(&slots(&scratch, 4)).unwrap();
    }

    #[test]
    fn refuses_a_shared_folder_or_user() {
        let scratch = Scratch::new();
        let mut all = slots(&scratch, 2);
        all[1].dir = all[0].dir.join("../0");
        assert!(check_separate(&all).unwrap_err().contains("share a folder"));

        let mut all = slots(&scratch, 2);
        all[1].dir = all[0].dir.join("inner");
        fs::create_dir_all(&all[1].dir).unwrap();
        assert!(check_separate(&all).unwrap_err().contains("share a folder"));

        let mut all = slots(&scratch, 2);
        all[1].number = 0;
        all[1].uid = AGENT_UID;
        assert!(check_separate(&all).unwrap_err().contains("share a number"));

        let mut all = slots(&scratch, 2);
        all[1].uid = AGENT_UID;
        assert!(
            check_separate(&all)
                .unwrap_err()
                .contains("must use user 10002")
        );
    }

    #[test]
    fn refuses_a_shared_source_or_a_folder_inside_one() {
        let scratch = Scratch::new();
        let mut all = slots(&scratch, 2);
        all[1].source = all[0].source.clone();
        assert!(check_separate(&all).unwrap_err().contains("source copy"));

        let mut all = slots(&scratch, 2);
        all[1].dir = all[0].source.join("upper");
        fs::create_dir_all(&all[1].dir).unwrap();
        assert!(
            check_separate(&all)
                .unwrap_err()
                .contains("folder and source")
        );

        let mut all = slots(&scratch, 1);
        all[0].dir = all[0].source.clone();
        assert!(check_separate(&all).unwrap_err().contains("overlaps"));
    }

    #[test]
    fn refuses_a_missing_folder() {
        let scratch = Scratch::new();
        let mut all = slots(&scratch, 1);
        all[0].dir = scratch.path().join("absent");
        assert!(check_separate(&all).unwrap_err().contains("cannot open"));
    }
}
