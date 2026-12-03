use super::snapshot::{Kind, Snapshot};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Write(String),
    Delete(String),
}

/// Cambió en ambos lados (o solo en el pendrive) y no coincide: se pregunta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub path: String,
    pub base: Option<Kind>,
    pub mac: Option<Kind>,
    pub drive: Option<Kind>,
}

#[derive(Debug, Default)]
pub struct ReturnPlan {
    pub actions: Vec<Action>,
    pub conflicts: Vec<Conflict>,
}

/// Comparación a 3 vías (base = foto al traer). Salida en orden de clave.
pub fn plan_return(base: &Snapshot, mac: &Snapshot, drive: &Snapshot) -> ReturnPlan {
    let paths: BTreeSet<&String> = base.keys().chain(mac.keys()).chain(drive.keys()).collect();
    let mut plan = ReturnPlan::default();
    for p in paths {
        let (s, m, d) = (base.get(p), mac.get(p), drive.get(p));
        if m == d {
            continue;
        }
        if d == s {
            plan.actions.push(if m.is_some() { Action::Write(p.clone()) } else { Action::Delete(p.clone()) });
        } else {
            plan.conflicts.push(Conflict { path: p.clone(), base: s.cloned(), mac: m.cloned(), drive: d.cloned() });
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: u64, t: i64) -> Kind {
        Kind::File { size, mtime_s: t, mtime_ns: 0, mode: 0o644 }
    }
    fn snap(items: &[(&str, Kind)]) -> Snapshot {
        items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn plan_unchanged_is_empty() {
        let s = snap(&[("a", f(1, 1)), ("b", Kind::Dir)]);
        let p = plan_return(&s, &s, &s);
        assert!(p.actions.is_empty() && p.conflicts.is_empty());
    }

    #[test]
    fn plan_applies_mac_changes() {
        let base = snap(&[("a", f(1, 1)), ("b", f(1, 1)), ("c", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2)), ("c", f(1, 1)), ("d", f(1, 1))]);
        let p = plan_return(&base, &mac, &base);
        assert_eq!(p.actions, vec![Action::Write("a".into()), Action::Delete("b".into()), Action::Write("d".into())]);
        assert!(p.conflicts.is_empty());
    }

    #[test]
    fn plan_detects_chmod() {
        let base = snap(&[("a", f(1, 1))]);
        let mac = snap(&[("a", Kind::File { size: 1, mtime_s: 1, mtime_ns: 0, mode: 0o755 })]);
        let p = plan_return(&base, &mac, &base);
        assert_eq!(p.actions, vec![Action::Write("a".into())]);
    }

    #[test]
    fn plan_conflict_when_both_changed_differently() {
        let base = snap(&[("a", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2))]);
        let drive = snap(&[("a", f(3, 3))]);
        let p = plan_return(&base, &mac, &drive);
        assert!(p.actions.is_empty());
        assert_eq!(p.conflicts.len(), 1);
        let c = &p.conflicts[0];
        assert_eq!(c.path, "a");
        assert_eq!((&c.base, &c.mac, &c.drive), (&Some(f(1, 1)), &Some(f(2, 2)), &Some(f(3, 3))));
    }

    #[test]
    fn plan_conflict_when_only_drive_changed() {
        let base = snap(&[("a", f(1, 1))]);
        let drive = snap(&[("a", f(3, 3))]);
        let p = plan_return(&base, &base, &drive);
        assert!(p.actions.is_empty());
        assert_eq!(p.conflicts.len(), 1);
        assert_eq!(p.conflicts[0].path, "a");
    }

    #[test]
    fn plan_same_change_on_both_sides_is_noop() {
        let base = snap(&[("a", f(1, 1))]);
        let new = snap(&[("a", f(2, 2))]);
        let p = plan_return(&base, &new, &new);
        assert!(p.actions.is_empty() && p.conflicts.is_empty());
    }

    #[test]
    fn plan_resumes_partial_return() {
        let base = snap(&[("a", f(1, 1)), ("b", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2))]);
        let drive = snap(&[("a", f(2, 2)), ("b", f(1, 1))]);
        let p = plan_return(&base, &mac, &drive);
        assert_eq!(p.actions, vec![Action::Delete("b".into())]);
        assert!(p.conflicts.is_empty());
    }
}
