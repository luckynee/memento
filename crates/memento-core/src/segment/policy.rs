use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentPolicy {
    pub scaffold_strip_tags: HashSet<String>,
    pub scaffold_unwrap_tags: HashSet<String>,
    pub ignored_tools: HashSet<String>,
    pub self_command_prefixes: Vec<String>,
    pub edit_tools: HashSet<String>,
    pub shell_tools: HashSet<String>,
    pub read_tools: HashSet<String>,
    pub todo_tools: HashSet<String>,
    pub subagent_tools: HashSet<String>,
    pub edit_input_max_chars: usize,
    pub command_max_chars: usize,
    pub failed_output_max_chars: usize,
    pub successful_output_max_chars: usize,
    pub subagent_output_max_chars: usize,
    pub chunk_max_chars: usize,
    pub chunk_overlap_chars: usize,
}

impl Default for SegmentPolicy {
    fn default() -> Self {
        Self {
            scaffold_strip_tags: tool_set(&[
                "system-reminder",
                "skill_content",
                "environment_context",
                "user_instructions",
                "command-message",
                "command-name",
                "local-command-stdout",
                "local-command-stderr",
                "local-command-caveat",
                "subagent",
                "memento-digest",
                "memento-recall",
                "memento-memory",
                "memento-continuation",
            ]),
            scaffold_unwrap_tags: tool_set(&["command-args"]),
            ignored_tools: tool_set(&["skill", "memory_search", "memory_note", "execute"]),
            self_command_prefixes: vec!["memento ".into(), "mementod ".into()],
            edit_tools: tool_set(&["edit", "write", "patch", "apply_patch", "multiedit"]),
            shell_tools: tool_set(&["bash", "shell"]),
            read_tools: tool_set(&["read", "grep", "glob", "list", "webfetch", "websearch"]),
            todo_tools: tool_set(&["todowrite"]),
            subagent_tools: tool_set(&["task", "subagent"]),
            edit_input_max_chars: Self::DEFAULT_EDIT_INPUT_MAX_CHARS,
            command_max_chars: Self::DEFAULT_COMMAND_MAX_CHARS,
            failed_output_max_chars: Self::DEFAULT_FAILED_OUTPUT_MAX_CHARS,
            successful_output_max_chars: Self::DEFAULT_SUCCESSFUL_OUTPUT_MAX_CHARS,
            subagent_output_max_chars: Self::DEFAULT_SUBAGENT_OUTPUT_MAX_CHARS,
            chunk_max_chars: Self::DEFAULT_CHUNK_MAX_CHARS,
            chunk_overlap_chars: Self::DEFAULT_CHUNK_OVERLAP_CHARS,
        }
    }
}

impl SegmentPolicy {
    pub const DEFAULT_EDIT_INPUT_MAX_CHARS: usize = 8000;
    pub const DEFAULT_COMMAND_MAX_CHARS: usize = 2000;
    pub const DEFAULT_FAILED_OUTPUT_MAX_CHARS: usize = 8000;
    pub const DEFAULT_SUCCESSFUL_OUTPUT_MAX_CHARS: usize = 8000;
    pub const DEFAULT_SUBAGENT_OUTPUT_MAX_CHARS: usize = 8000;
    pub const DEFAULT_CHUNK_MAX_CHARS: usize = 1000;
    pub const DEFAULT_CHUNK_OVERLAP_CHARS: usize = 150;
}

fn tool_set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}
