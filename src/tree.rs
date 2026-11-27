//! The parent/child process tree that `fork()` builds.
//!
//! Built from `(pid, ppid)` pairs only, so the CLI, the TUI and `info` share
//! it. A process whose parent isn't in the set (PID 1, kernel threads under
//! PID 0, or an orphan whose parent we never saw) becomes a root.

use std::collections::{HashMap, HashSet};

use crate::procfs::Pid;

/// Indentation stops growing past this depth; deeper rows are marked `…`.
/// Without a cap, output size grows with the square of the depth.
const MAX_DRAWN_DEPTH: usize = 40;

#[derive(Debug, Clone, Default)]
pub struct Tree {
    parent: HashMap<Pid, Pid>,
    children: HashMap<Pid, Vec<Pid>>,
    roots: Vec<Pid>,
}

impl Tree {
    pub fn build(pairs: impl IntoIterator<Item = (Pid, Pid)>) -> Tree {
        let parent: HashMap<Pid, Pid> = pairs.into_iter().collect();
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        let mut roots = Vec::new();
        for (&pid, &ppid) in &parent {
            if ppid != pid && parent.contains_key(&ppid) {
                children.entry(ppid).or_default().push(pid);
            } else {
                roots.push(pid);
            }
        }
        roots.sort_unstable();
        for list in children.values_mut() {
            list.sort_unstable();
        }
        Tree { parent, children, roots }
    }

    pub fn roots(&self) -> &[Pid] {
        &self.roots
    }

    pub fn children(&self, pid: Pid) -> &[Pid] {
        self.children.get(&pid).map_or(&[], Vec::as_slice)
    }

    /// Parent, grandparent, ... up to (not including) the point where the
    /// chain leaves the tree.
    pub fn ancestors(&self, pid: Pid) -> Vec<Pid> {
        let mut chain = Vec::new();
        let mut seen = HashSet::from([pid]);
        let mut current = pid;
        while let Some(&ppid) = self.parent.get(&current) {
            if !self.parent.contains_key(&ppid) || !seen.insert(ppid) {
                break;
            }
            chain.push(ppid);
            current = ppid;
        }
        chain
    }

    pub fn descendants(&self, pid: Pid) -> Vec<Pid> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([pid]);
        let mut stack = vec![pid];
        while let Some(next) = stack.pop() {
            for &child in self.children(next) {
                if seen.insert(child) {
                    out.push(child);
                    stack.push(child);
                }
            }
        }
        out
    }

    /// Depth-first `(pid, depth)` list in display order.
    pub fn flatten(&self) -> Vec<(Pid, usize)> {
        let mut out = Vec::new();
        self.walk(None, &mut |pid, depth, _| out.push((pid, depth)));
        out
    }

    /// Text lines with box-drawing connectors. `root` limits output to that
    /// subtree (empty if the PID isn't present).
    pub fn render(&self, root: Option<Pid>, label: impl Fn(Pid) -> String) -> Vec<String> {
        let mut lines = Vec::new();
        self.walk(root, &mut |pid, _, prefix| lines.push(format!("{prefix}{}", label(pid))));
        lines
    }

    fn walk(&self, root: Option<Pid>, visit: &mut dyn FnMut(Pid, usize, &str)) {
        let mut seen = HashSet::new();
        let starts: Vec<Pid> = match root {
            Some(pid) if self.parent.contains_key(&pid) => vec![pid],
            Some(_) => return,
            None => self.roots.clone(),
        };
        for pid in starts {
            self.walk_from(pid, &mut seen, visit);
        }
        if root.is_none() {
            // Members of a parent cycle are never reached from a root; show
            // them anyway rather than silently dropping processes.
            let mut rest: Vec<Pid> = self.parent.keys().copied().filter(|p| !seen.contains(p)).collect();
            rest.sort_unstable();
            for pid in rest {
                self.walk_from(pid, &mut seen, visit);
            }
        }
    }

    /// Pre-order depth-first walk with an explicit stack, so a pathologically
    /// deep fork chain can't overflow the call stack.
    fn walk_from(&self, start: Pid, seen: &mut HashSet<Pid>, visit: &mut dyn FnMut(Pid, usize, &str)) {
        let mut stack = vec![(start, 0, String::new(), String::new())];
        while let Some((pid, depth, prefix, child_prefix)) = stack.pop() {
            if !seen.insert(pid) {
                continue;
            }
            visit(pid, depth, &prefix);
            let kids = self.children(pid);
            // Pushed in reverse so the lowest PID is visited first.
            for (i, &child) in kids.iter().enumerate().rev() {
                let last = i + 1 == kids.len();
                let (branch, below) = if depth < MAX_DRAWN_DEPTH {
                    (
                        format!("{child_prefix}{}", if last { "└─ " } else { "├─ " }),
                        format!("{child_prefix}{}", if last { "   " } else { "│  " }),
                    )
                } else {
                    (format!("{child_prefix}… "), child_prefix.clone())
                };
                stack.push((child, depth + 1, branch, below));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    //  1
    //  ├─ 10
    //  │  ├─ 11
    //  │  └─ 12
    //  └─ 20
    //  99 (parent 50 is gone: orphan root)
    fn sample() -> Tree {
        Tree::build([(1, 0), (10, 1), (20, 1), (12, 10), (11, 10), (99, 50)])
    }

    #[test]
    fn roots_are_processes_without_a_live_parent() {
        assert_eq!(sample().roots(), &[1, 99]);
    }

    #[test]
    fn children_are_sorted_by_pid() {
        let tree = sample();
        assert_eq!(tree.children(1), &[10, 20]);
        assert_eq!(tree.children(10), &[11, 12]);
        assert!(tree.children(11).is_empty());
        assert!(tree.children(12345).is_empty());
    }

    #[test]
    fn ancestors_walk_up_to_the_root() {
        let tree = sample();
        assert_eq!(tree.ancestors(12), vec![10, 1]);
        assert!(tree.ancestors(1).is_empty());
        assert!(tree.ancestors(99).is_empty());
    }

    #[test]
    fn descendants_include_grandchildren() {
        let mut d = sample().descendants(1);
        d.sort();
        assert_eq!(d, vec![10, 11, 12, 20]);
        assert!(sample().descendants(20).is_empty());
    }

    #[test]
    fn render_draws_box_lines() {
        let lines = sample().render(None, |pid| format!("p{pid}"));
        assert_eq!(lines, vec!["p1", "├─ p10", "│  ├─ p11", "│  └─ p12", "└─ p20", "p99",]);
    }

    #[test]
    fn render_from_a_subtree_root() {
        let lines = sample().render(Some(10), |pid| pid.to_string());
        assert_eq!(lines, vec!["10", "├─ 11", "└─ 12"]);
        assert!(sample().render(Some(777), |pid| pid.to_string()).is_empty());
    }

    #[test]
    fn self_parent_and_cycles_do_not_hang() {
        // PID 0-style self parent, and a 2-cycle that can't happen on a real
        // system but could in a corrupted fake /proc.
        let tree = Tree::build([(5, 5), (7, 8), (8, 7)]);
        assert!(tree.roots().contains(&5));
        let lines = tree.render(None, |pid| pid.to_string());
        assert!(lines.contains(&"5".to_string()));
        assert!(tree.ancestors(7).len() <= 2);
    }

    #[test]
    fn flatten_gives_depth_for_each_visible_pid() {
        let flat = sample().flatten();
        assert_eq!(flat, vec![(1, 0), (10, 1), (11, 2), (12, 2), (20, 1), (99, 0)]);
    }

    #[test]
    fn a_very_deep_chain_does_not_overflow_the_stack() {
        // pid_max can be 4 million; a fork chain this deep is pathological but legal.
        let depth = 100_000;
        let tree = Tree::build((1..=depth).map(|pid| (pid, pid - 1)));
        let flat = tree.flatten();
        assert_eq!(flat.len(), depth as usize);
        assert_eq!(flat.last(), Some(&(depth, depth as usize - 1)));
        let lines = tree.render(None, |pid| pid.to_string());
        assert_eq!(lines.len(), depth as usize);
        assert!(lines[40].starts_with("   ") && lines[40].ends_with("└─ 41"), "{}", lines[40]);
        assert!(lines[41].ends_with("… 42"), "past the cap rows are marked: {}", lines[41]);
        assert_eq!(lines[41].chars().count(), lines[99_999].chars().count() - 4, "indent stops growing");
    }
}
