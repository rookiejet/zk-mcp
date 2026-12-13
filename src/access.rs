//! Which tools modify the notebook, and which of those destroy data.
//!
//! Two names carry the whole classification. `WRITE_TOOLS` is every tool
//! that modifies a note file or creates one; `DESTRUCTIVE_TOOLS` is the
//! subset that can lose data (overwrite, delete, rename away). The
//! server derives its instructions, its startup guards, and the tools it
//! removes from the access mode from these sets, so a new tool is
//! classified in exactly one place. Tests assert that every advertised
//! tool's annotations agree with the classification.

/// Tools that modify a note file or create one.
pub const WRITE_TOOLS: [&str; 7] = [
    "create_note",
    "append_note",
    "update_note",
    "delete_note",
    "update_frontmatter",
    "move_note",
    "smart_create_note",
];

/// Write tools that can lose data: they overwrite, delete, or rename away
/// an existing note.
pub const DESTRUCTIVE_TOOLS: [&str; 4] = [
    "update_note",
    "delete_note",
    "update_frontmatter",
    "move_note",
];

/// Whether `name` modifies a note file or creates one.
pub fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

/// Whether `name` is a write tool that can lose data.
pub fn is_destructive_tool(name: &str) -> bool {
    DESTRUCTIVE_TOOLS.contains(&name)
}

/// What the server is allowed to do, set by its command-line flags,
/// environment variables, and config file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    /// Offer the write tools at all. When false, the notebook is read-only.
    pub writes: bool,
    /// Offer the destructive write tools (update, delete, move). Meaningless
    /// when writes are off, and never implies writes by itself.
    pub destructive: bool,
}

impl Access {
    /// The modes this server can be started in. `allow_writes` and
    /// `allow_destructive` are the already-resolved values (the destructive
    /// flag defaults to following the write flag).
    pub fn new(allow_writes: bool, allow_destructive: bool) -> Self {
        Self {
            writes: allow_writes,
            destructive: allow_writes && allow_destructive,
        }
    }

    /// Whether the named tool is offered under this mode.
    pub fn allows(&self, tool: &str) -> bool {
        if is_destructive_tool(tool) {
            self.destructive
        } else if is_write_tool(tool) {
            self.writes
        } else {
            true
        }
    }

    /// A startup guard message when this mode still offers a tool whose
    /// name contradicts it, or `None` when the mode is coherent. The
    /// destructive names (delete, update, move) are the only ones a mode
    /// can contradict, so this is the single predicate they are checked
    /// against.
    pub fn mode_conflict(&self, tool: &str) -> Option<String> {
        if self.allows(tool) {
            return None;
        }
        if is_destructive_tool(tool) {
            Some(format!(
                "the {tool} tool is not offered in this mode; restart without \
                 --read-only and --disable-destructive to allow it"
            ))
        } else {
            Some(format!(
                "the {tool} tool is not offered in this mode; restart without \
                 --read-only to allow it"
            ))
        }
    }

    /// One line describing the mode, for the server instructions. Never
    /// empty: every launch states which tools it offers.
    pub fn description(&self) -> String {
        match (self.writes, self.destructive) {
            (false, _) => "This server is read-only: the write tools (create_note, append_note, \
                 update_note, delete_note, update_frontmatter, move_note, smart_create_note) \
                 are not offered. Restart without --read-only to allow writes."
                .to_string(),
            (true, false) => "This server offers additive writes (create_note, append_note, \
                 smart_create_note) but not destructive ones: update_note, delete_note, \
                 update_frontmatter, and move_note, which overwrite or remove existing \
                 notes, are not offered. Restart without --disable-destructive to allow them."
                .to_string(),
            (true, true) => "This server offers every tool, including the destructive ones \
                 (update_note, delete_note, update_frontmatter, move_note) that \
                 overwrite or remove existing notes."
                .to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destructive_tools_are_writes() {
        for tool in DESTRUCTIVE_TOOLS {
            assert!(is_write_tool(tool), "{tool} is not in WRITE_TOOLS");
        }
    }

    #[test]
    fn every_mode_description_names_its_remedy() {
        let read_only = Access::new(false, false);
        assert!(
            read_only.description().contains("--read-only"),
            "{}",
            read_only.description()
        );
        let additive = Access::new(true, false);
        assert!(
            additive.description().contains("--disable-destructive"),
            "{}",
            additive.description()
        );
        let full = Access::new(true, true);
        assert!(
            full.description().contains("destructive"),
            "{}",
            full.description()
        );
    }

    #[test]
    fn destructive_flag_alone_does_not_enable_writes() {
        let access = Access::new(false, true);
        assert!(!access.writes);
        assert!(!access.destructive);
        assert!(!access.allows("delete_note"));
        assert!(!access.allows("create_note"));
        assert!(access.allows("search_notes"));
    }

    #[test]
    fn read_only_mode_offers_no_write_tool() {
        let access = Access::new(false, false);
        for tool in WRITE_TOOLS {
            assert!(!access.allows(tool), "{tool} offered read-only");
            assert!(
                access.mode_conflict(tool).is_some(),
                "{tool} has no conflict"
            );
        }
        assert!(access.allows("search_notes"));
        assert!(access.mode_conflict("search_notes").is_none());
    }

    #[test]
    fn additive_mode_offers_only_additive_writes() {
        let access = Access::new(true, false);
        for tool in DESTRUCTIVE_TOOLS {
            assert!(!access.allows(tool), "{tool} offered additively");
        }
        for tool in WRITE_TOOLS {
            if !is_destructive_tool(tool) {
                assert!(access.allows(tool), "{tool} not offered additively");
            }
        }
    }

    #[test]
    fn full_mode_offers_everything() {
        let access = Access::new(true, true);
        for tool in WRITE_TOOLS {
            assert!(access.allows(tool), "{tool} not offered in full mode");
        }
    }
}
