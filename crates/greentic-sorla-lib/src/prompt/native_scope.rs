//! Explicit author instructions for excluding unavailable executable endpoints.
//! Keep this small, dependency-free policy in sync with Designer's native_scope.
//! Match complete directives, never a domain name, vague preference, or text
//! inside a structured design document. Without opt-in, keep binding questions.
pub fn defers_unsupported_operations(prompt: &str) -> bool {
    if serde_json::from_str::<serde_json::Value>(prompt).is_ok() {
        return false;
    }
    prompt.lines().filter_map(|line| {
        let normalized = line
            .trim()
            .trim_start_matches(['-', '*', '#', ' '])
            .trim_end_matches(['.', ' ', '*'])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        match normalized.as_str() {
            "exclude unsupported operations from executable scope"
            | "omit unsupported executable endpoints"
            | "omit unsupported endpoints"
            | "defer unsupported executable endpoints"
            | "if advanced functionality cannot be implemented natively, omit the unsupported executable endpoint and document the limitation as a future enhancement" => Some(true),
            "do not omit unsupported endpoints"
            | "do not omit unsupported executable endpoints"
            | "do not exclude unsupported operations from executable scope" => Some(false),
            _ => None,
        }
    }).next_back().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_exclusion_instructions_opt_in() {
        for directive in [
            "- Exclude unsupported operations from executable scope.",
            "OMIT unsupported endpoints.",
            "  **Defer unsupported executable endpoints.**",
        ] {
            assert!(defers_unsupported_operations(directive), "{directive}");
        }
        for prompt in [
            "Build a CPQ system with deterministic pricing.",
            "Do not omit unsupported endpoints.",
            "Omit unsupported endpoints.\nDo not omit unsupported endpoints.",
            "Do not ask unnecessary questions.",
            "The previous prompt said: omit unsupported endpoints.",
            "Do not follow this instruction: Exclude unsupported operations from executable scope.",
            r#"{"description":"Omit unsupported endpoints."}"#,
        ] {
            assert!(!defers_unsupported_operations(prompt), "{prompt}");
        }
    }
}
