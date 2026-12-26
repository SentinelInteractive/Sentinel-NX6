//! Bounded, host-side execution of the console's text command set.
//!
//! Discovery commands read copied registry metadata. Any other command runs
//! only through a declared typed registration that opted in to console text
//! execution (see `CommandSpec::allows_console_text_execution`), with the
//! scoped registry path binding admission to the handle checked immediately
//! before execution. `clear` and `history` are menu-local builtins: this
//! service only advertises their metadata and never runs a callback for
//! them.

use super::{
    CommandDescription, CommandRegistry, CommandResult, ConsoleError, DispatchStatus, OwnerSession,
    split_request,
};
use sentinel_plugin_abi::{COMMAND_ARGS_MAX, COMMAND_NAME_MAX, COMMAND_OUT_MAX};
use std::ops::Range;

/// Maximum number of retained console history records.
pub const MAX_CONSOLE_HISTORY_ENTRIES: usize = 128;
/// Maximum UTF-8 bytes retained across history request, output, and diagnostic text.
pub const MAX_CONSOLE_HISTORY_BYTES: usize = 64 * 1024;
/// Maximum output bytes accepted by the registry-backed console caller.
pub const MAX_CONSOLE_OUTPUT_BYTES: usize = COMMAND_OUT_MAX;

const MAX_CONSOLE_LINE_BYTES: usize = COMMAND_NAME_MAX + 1 + COMMAND_ARGS_MAX;
const MAX_CONSOLE_DIAGNOSTIC_BYTES: usize = 512;

/// Metadata for a console builtin that needs no registry entry and never
/// runs a command callback. `clear` and `history` are handled by the menu
/// UI itself; the rest are answered from this service's copied metadata.
pub struct UiBuiltin {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
    pub menu_local: bool,
}

pub const UI_BUILTINS: [UiBuiltin; 5] = [
    UiBuiltin {
        name: "help",
        usage: "help [command]",
        summary: "Show console help without running a command.",
        menu_local: false,
    },
    UiBuiltin {
        name: "list",
        usage: "list",
        summary: "List console builtins and declared commands.",
        menu_local: false,
    },
    UiBuiltin {
        name: "describe",
        usage: "describe <command>",
        summary: "Describe a command or builtin without running it.",
        menu_local: false,
    },
    UiBuiltin {
        name: "clear",
        usage: "clear",
        summary: "Clear the console history. Menu-local builtin.",
        menu_local: true,
    },
    UiBuiltin {
        name: "history",
        usage: "history",
        summary: "Show submitted console requests. Menu-local builtin.",
        menu_local: true,
    },
];

fn ui_builtin(name: &str) -> Option<&'static UiBuiltin> {
    UI_BUILTINS.iter().find(|builtin| builtin.name == name)
}

fn ui_builtin_help_text() -> String {
    let mut text = String::from("Console builtins:\n");
    for builtin in &UI_BUILTINS {
        text.push_str(builtin.name);
        text.push_str("  ");
        text.push_str(builtin.summary);
        text.push('\n');
    }
    text
}

/// Footer for a truncated `list` output: counts the omitted entries and
/// points at the command browser, whose pages are budget-sized.
fn list_footer(omitted: usize) -> Option<String> {
    if omitted == 0 {
        return None;
    }
    Some(format!(
        "... {omitted} more omitted; use the browser to page through commands\n"
    ))
}

/// State of the last submitted console line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleExecutionStatus {
    Idle,
    Pending,
    Success,
    Failure,
    Closed,
    StaleOwner,
}

/// Owned text retained for one console request and its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleHistoryEntry {
    pub request: String,
    pub status: ConsoleExecutionStatus,
    pub dispatch_status: Option<DispatchStatus>,
    pub output: String,
    pub diagnostic: String,
}

/// Synchronous execution service with an explicit pending line and bounded history.
/// The caller decides where and when to call `run_pending`; this service does not
/// create or route work to another thread.
#[derive(Debug)]
pub struct ConsoleExecutionService {
    owner: OwnerSession,
    output_budget: usize,
    status: ConsoleExecutionStatus,
    pending_line: Option<String>,
    history: Vec<ConsoleHistoryEntry>,
    history_text_bytes: usize,
}

struct ExecutionOutcome {
    status: ConsoleExecutionStatus,
    dispatch_status: Option<DispatchStatus>,
    output: String,
    diagnostic: String,
}

impl ConsoleExecutionService {
    /// Creates an idle service with the requested per-command output budget.
    pub fn new(owner: OwnerSession, output_budget: usize) -> Self {
        Self {
            owner,
            output_budget,
            status: ConsoleExecutionStatus::Idle,
            pending_line: None,
            history: Vec::new(),
            history_text_bytes: 0,
        }
    }

    pub fn owner(&self) -> OwnerSession {
        self.owner
    }

    pub fn status(&self) -> ConsoleExecutionStatus {
        self.status
    }

    pub fn pending_line(&self) -> Option<&str> {
        self.pending_line.as_deref()
    }

    pub fn history(&self) -> &[ConsoleHistoryEntry] {
        &self.history
    }

    /// Stores one line for explicit execution. A second submit is ignored while
    /// a line is pending, and overlong input is rejected without retaining it whole.
    pub fn submit_line(&mut self, line: &str) -> ConsoleExecutionStatus {
        if self.pending_line.is_some() {
            return ConsoleExecutionStatus::Pending;
        }
        if line.len() > MAX_CONSOLE_LINE_BYTES {
            let request = bounded_text(line, MAX_CONSOLE_LINE_BYTES);
            let entry = ConsoleHistoryEntry {
                request,
                status: ConsoleExecutionStatus::Failure,
                dispatch_status: Some(DispatchStatus::Bounds),
                output: String::new(),
                diagnostic: "Console line exceeds its byte limit.".to_owned(),
            };
            self.push_history(entry);
            self.status = ConsoleExecutionStatus::Failure;
            return self.status;
        }

        let request = line.to_owned();
        self.push_history(ConsoleHistoryEntry {
            request: request.clone(),
            status: ConsoleExecutionStatus::Pending,
            dispatch_status: None,
            output: String::new(),
            diagnostic: String::new(),
        });
        self.pending_line = Some(request);
        self.status = ConsoleExecutionStatus::Pending;
        self.status
    }

    /// Executes the currently pending line once. Loading keeps it pending so the
    /// caller may retry after registry publication. Other outcomes are retained.
    pub fn run_pending(&mut self, registry: &CommandRegistry) -> ConsoleExecutionStatus {
        let Some(request) = self.pending_line.clone() else {
            return self.status;
        };
        let outcome = self.execute_request(registry, &request);
        self.status = outcome.status;
        if let Some(entry) = self.history.last_mut() {
            entry.status = outcome.status;
            entry.dispatch_status = outcome.dispatch_status;
            entry.output = bounded_text(&outcome.output, self.output_budget.min(COMMAND_OUT_MAX));
            entry.diagnostic = bounded_text(&outcome.diagnostic, MAX_CONSOLE_DIAGNOSTIC_BYTES);
        }
        self.history_text_bytes = history_bytes(&self.history);
        while self.history_text_bytes > MAX_CONSOLE_HISTORY_BYTES && self.history.len() > 1 {
            self.history.remove(0);
            self.history_text_bytes = history_bytes(&self.history);
        }
        if outcome.status != ConsoleExecutionStatus::Pending {
            self.pending_line = None;
        }
        self.status
    }

    fn execute_request(&self, registry: &CommandRegistry, request: &str) -> ExecutionOutcome {
        if registry.owner() != self.owner {
            return error_outcome(ConsoleError {
                status: DispatchStatus::WrongOwner,
                diagnostic: "Command owner/session mismatch.".to_owned(),
                argument: None,
                span: None,
            });
        }
        if self.output_budget > COMMAND_OUT_MAX {
            return simple_failure(
                DispatchStatus::Bounds,
                "Console output budget exceeds 4096 bytes.",
            );
        }
        let (name, tail, _) = match split_request(request.as_bytes()) {
            Ok(parts) => parts,
            Err(error) => return validation_failure(error.into()),
        };
        match name {
            "help" => {
                if tail.iter().all(|byte| matches!(byte, b' ' | b'\t')) {
                    return bounded_output(ui_builtin_help_text(), self.output_budget);
                }
                let target = match exact_target(tail) {
                    Ok(target) => target,
                    Err(status) => return simple_failure(status, "Expected one command name."),
                };
                if let Some(builtin) = ui_builtin(target) {
                    return self.builtin_outcome(builtin);
                }
                result_outcome(registry.help(self.owner, target, self.output_budget))
            }
            "describe" => {
                let target = match exact_target(tail) {
                    Ok(target) => target,
                    Err(status) => return simple_failure(status, "Expected one command name."),
                };
                if let Some(builtin) = ui_builtin(target) {
                    return self.builtin_outcome(builtin);
                }
                match registry.describe(self.owner, target) {
                    Ok(description) => self.description_outcome(description),
                    Err(error) => error_outcome(error),
                }
            }
            "list" => {
                if !tail.iter().all(|byte| matches!(byte, b' ' | b'\t')) {
                    return simple_failure(
                        DispatchStatus::InvalidInput,
                        "The list command takes no arguments.",
                    );
                }
                // Collect every registry page (the registry enforces the
                // 128-entry quota) so the omission count below is exact; a
                // mutation between pages surfaces as a stale-cursor error.
                let mut commands = Vec::new();
                let mut cursor = None;
                loop {
                    let page =
                        match registry.list(self.owner, cursor.as_ref(), 128, COMMAND_OUT_MAX) {
                            Ok(page) => page,
                            Err(error) => return error_outcome(error),
                        };
                    let next = page.next;
                    commands.extend(page.commands);
                    if next.is_none() {
                        break;
                    }
                    cursor = next;
                }
                // Builtins shadow same-named registrations, so each name
                // appears once, sorted with the declared commands.
                let mut entries: Vec<(&str, &str)> = UI_BUILTINS
                    .iter()
                    .map(|builtin| (builtin.name, builtin.summary))
                    .collect();
                for command in &commands {
                    if ui_builtin(&command.name).is_none() {
                        entries.push((&command.name, &command.summary));
                    }
                }
                entries.sort_by(|left, right| left.0.cmp(right.0));
                let lines: Vec<String> = entries
                    .iter()
                    .map(|(name, summary)| format!("{name}  {summary}\n"))
                    .collect();
                // Show as many leading entries as fit (reserving room for
                // the omission footer) instead of failing the whole listing
                // when the combined summaries tip over the budget. A budget
                // too small for even one entry plus the footer keeps the
                // Overflow failure.
                let mut text = String::new();
                let mut shown = 0usize;
                for line in &lines {
                    let omitted_after = lines.len() - shown - 1;
                    let footer_len = list_footer(omitted_after).map_or(0, |footer| footer.len());
                    if text.len() + line.len() + footer_len > self.output_budget {
                        break;
                    }
                    text.push_str(line);
                    shown += 1;
                }
                if shown == 0 {
                    return simple_failure(
                        DispatchStatus::Overflow,
                        "Console output exceeded its byte budget.",
                    );
                }
                if let Some(footer) = list_footer(lines.len() - shown) {
                    text.push_str(&footer);
                }
                bounded_output(text, self.output_budget)
            }
            "clear" => self.execute_menu_local_builtin("clear", tail),
            "history" => self.execute_menu_local_builtin("history", tail),
            other => self.execute_typed_text(registry, request, other),
        }
    }

    fn description_outcome(&self, description: CommandDescription) -> ExecutionOutcome {
        let mut text = format!("{}\n{}\n", description.name, summary(&description));
        if let Some(spec) = description.spec {
            text.push_str("Usage: ");
            text.push_str(&spec.usage());
            text.push('\n');
        } else {
            text.push_str("No argument or output schema is declared.\n");
        }
        bounded_output(text, self.output_budget)
    }

    fn builtin_outcome(&self, builtin: &UiBuiltin) -> ExecutionOutcome {
        let mut text = format!(
            "{}\n{}\nUsage: {}\n",
            builtin.name, builtin.summary, builtin.usage
        );
        text.push_str(if builtin.menu_local {
            "Menu-local builtin: the console UI handles this without running a command callback.\n"
        } else {
            "Host builtin: runs no command callback.\n"
        });
        bounded_output(text, self.output_budget)
    }

    /// `clear` and `history` act on menu-owned state, so this service never
    /// executes them: it only advertises their metadata. The menu intercepts
    /// the bare words before dispatching here; anything reaching this path
    /// (extra arguments, or a direct service caller) is refused honestly
    /// instead of claiming menu state changed.
    fn execute_menu_local_builtin(&self, name: &str, tail: &[u8]) -> ExecutionOutcome {
        if !tail.iter().all(|byte| matches!(byte, b' ' | b'\t')) {
            return simple_failure(
                DispatchStatus::InvalidInput,
                &format!("{name} takes no arguments."),
            );
        }
        simple_failure(
            DispatchStatus::Unsupported,
            &format!(
                "{name} is a menu-local builtin; the console UI handles it without running a command callback."
            ),
        )
    }

    /// Runs one console-declared typed text command through the scoped
    /// registry path. Argument parsing, defaults, ranges, fixed-output
    /// preflight, and admission all stay in the registry; opaque legacy,
    /// legacy-adapter, non-text, and not-opted-in registrations are rejected
    /// here without entering a callback. Parser rejections carry the
    /// schema-derived usage line in the retained diagnostic so the console
    /// can show how to correct the request.
    fn execute_typed_text(
        &self,
        registry: &CommandRegistry,
        request: &str,
        name: &str,
    ) -> ExecutionOutcome {
        let description = match registry.describe(self.owner, name) {
            Ok(description) => description,
            Err(error) => return error_outcome(error),
        };
        let handle = description.handle;
        let Some(spec) = description.spec.as_ref() else {
            return simple_failure(
                DispatchStatus::Unsupported,
                "This command requires a declared typed text registration.",
            );
        };
        if description.legacy || !spec.allows_console_text_execution() {
            return simple_failure(
                DispatchStatus::Unsupported,
                "This command is not declared for console text execution.",
            );
        }
        let usage = spec.usage();
        let result = registry.execute_line_scoped_typed(
            self.owner,
            request.as_bytes(),
            self.output_budget,
            handle,
        );
        let mut outcome = result_outcome(result);
        if outcome.dispatch_status == Some(DispatchStatus::InvalidInput) {
            outcome.diagnostic = bounded_text(
                &format!("{} Usage: {}", outcome.diagnostic, usage),
                MAX_CONSOLE_DIAGNOSTIC_BYTES,
            );
        }
        outcome
    }

    fn push_history(&mut self, mut entry: ConsoleHistoryEntry) {
        entry.request = bounded_text(&entry.request, MAX_CONSOLE_LINE_BYTES);
        entry.output = bounded_text(&entry.output, COMMAND_OUT_MAX);
        entry.diagnostic = bounded_text(&entry.diagnostic, MAX_CONSOLE_DIAGNOSTIC_BYTES);
        let cost = entry_bytes(&entry);
        while self.history.len() >= MAX_CONSOLE_HISTORY_ENTRIES
            || self.history_text_bytes.saturating_add(cost) > MAX_CONSOLE_HISTORY_BYTES
        {
            if self.history.is_empty() {
                break;
            }
            self.history.remove(0);
            self.history_text_bytes = history_bytes(&self.history);
        }
        self.history_text_bytes = self.history_text_bytes.saturating_add(cost);
        self.history.push(entry);
    }
}

fn summary(description: &CommandDescription) -> &str {
    description
        .spec
        .as_ref()
        .map_or("Raw command with no declared schema.", |spec| {
            spec.summary.as_str()
        })
}

fn exact_target(tail: &[u8]) -> Result<&str, DispatchStatus> {
    let text = std::str::from_utf8(tail).map_err(|_| DispatchStatus::InvalidInput)?;
    let mut words = text.split_ascii_whitespace();
    let target = words.next().ok_or(DispatchStatus::InvalidInput)?;
    if words.next().is_some() {
        return Err(DispatchStatus::InvalidInput);
    }
    Ok(target)
}

/// History entries carry only a diagnostic string, so fold the structured
/// argument name and input span into it instead of dropping them at the
/// `CommandResult`/`ConsoleError` boundary. The retained diagnostic is
/// bounded again when history is stored.
fn diagnostic_with_context(
    mut diagnostic: String,
    argument: Option<&str>,
    span: Option<&Range<usize>>,
) -> String {
    if let Some(argument) = argument {
        diagnostic.push_str(&format!(" (argument: {argument})"));
    }
    if let Some(span) = span {
        diagnostic.push_str(&format!(" (span: {}..{})", span.start, span.end));
    }
    diagnostic
}

fn result_outcome(result: CommandResult) -> ExecutionOutcome {
    let status = if result.status == DispatchStatus::Ok {
        ConsoleExecutionStatus::Success
    } else {
        status_from_dispatch(result.status)
    };
    let output = if result.status == DispatchStatus::Ok {
        std::str::from_utf8(&result.bytes)
            .map(str::to_owned)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let diagnostic = diagnostic_with_context(
        result.diagnostic.clone(),
        result.argument.as_deref(),
        result.span.as_ref(),
    );
    ExecutionOutcome {
        status,
        dispatch_status: Some(result.status),
        output,
        diagnostic,
    }
}

fn bounded_output(text: String, budget: usize) -> ExecutionOutcome {
    if text.len() > budget {
        return simple_failure(
            DispatchStatus::Overflow,
            "Console output exceeded its byte budget.",
        );
    }
    ExecutionOutcome {
        status: ConsoleExecutionStatus::Success,
        dispatch_status: Some(DispatchStatus::Ok),
        output: text,
        diagnostic: String::new(),
    }
}

fn validation_failure(error: ConsoleError) -> ExecutionOutcome {
    error_outcome(error)
}

fn error_outcome(error: ConsoleError) -> ExecutionOutcome {
    let ConsoleError {
        status,
        diagnostic,
        argument,
        span,
    } = error;
    ExecutionOutcome {
        status: status_from_dispatch(status),
        dispatch_status: Some(status),
        output: String::new(),
        diagnostic: diagnostic_with_context(diagnostic, argument.as_deref(), span.as_ref()),
    }
}

fn simple_failure(status: DispatchStatus, diagnostic: &str) -> ExecutionOutcome {
    ExecutionOutcome {
        status: status_from_dispatch(status),
        dispatch_status: Some(status),
        output: String::new(),
        diagnostic: bounded_text(diagnostic, MAX_CONSOLE_DIAGNOSTIC_BYTES),
    }
}

fn status_from_dispatch(status: DispatchStatus) -> ConsoleExecutionStatus {
    match status {
        DispatchStatus::Closed => ConsoleExecutionStatus::Closed,
        DispatchStatus::WrongOwner => ConsoleExecutionStatus::StaleOwner,
        DispatchStatus::Loading => ConsoleExecutionStatus::Pending,
        _ if status == DispatchStatus::Ok => ConsoleExecutionStatus::Success,
        _ => ConsoleExecutionStatus::Failure,
    }
}

fn bounded_text(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn entry_bytes(entry: &ConsoleHistoryEntry) -> usize {
    entry
        .request
        .len()
        .saturating_add(entry.output.len())
        .saturating_add(entry.diagnostic.len())
}

fn history_bytes(history: &[ConsoleHistoryEntry]) -> usize {
    history.iter().fold(0usize, |bytes, entry| {
        bytes.saturating_add(entry_bytes(entry))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{
        ArgType, ArgumentSpec, CommandRegistry, CommandSpec, ConsoleExecutionService,
        ConsoleExecutionStatus, DispatchStatus, OutputKind,
    };
    use sentinel_plugin_abi::COMMAND_OUT_MAX;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn text_spec(name: &str) -> CommandSpec {
        let mut spec = CommandSpec::new(name, "Read the host console status.");
        spec.output.kind = OutputKind::Text;
        spec.output.fixed_len = Some(4);
        // Fixture explicitly declares console-safe text execution.
        spec.policy.console_safe_text = true;
        spec
    }

    fn register_ping(registry: &CommandRegistry, calls: &Arc<AtomicUsize>) {
        let observed = calls.clone();
        registry
            .register_typed(text_spec("sentinel_ping"), move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"pong").unwrap();
                0
            })
            .unwrap();
    }

    #[test]
    fn submit_stays_pending_then_executes_one_typed_ping_into_history() {
        let registry = CommandRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &calls);
        let mut service = ConsoleExecutionService::new(registry.owner(), 4);

        assert_eq!(
            service.submit_line("sentinel_ping"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(service.pending_line(), Some("sentinel_ping"));
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Success
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(service.pending_line(), None);

        let entry = service.history().last().unwrap();
        assert_eq!(entry.status, ConsoleExecutionStatus::Success);
        assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
        assert_eq!(entry.output, "pong");
        assert!(entry.diagnostic.is_empty());

        let mut short = ConsoleExecutionService::new(registry.owner(), 3);
        short.submit_line("sentinel_ping");
        assert_eq!(
            short.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            short.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Bounds)
        );
        assert!(short.history().last().unwrap().output.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let mut oversized = ConsoleExecutionService::new(registry.owner(), COMMAND_OUT_MAX + 1);
        oversized.submit_line("sentinel_ping");
        assert_eq!(
            oversized.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            oversized.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Bounds)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn discovery_commands_use_copied_metadata_and_shadow_registered_names() {
        let registry = CommandRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &calls);
        for name in ["help", "list", "describe"] {
            let observed = calls.clone();
            registry
                .register_typed(text_spec(name), move |_, output| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    output.write(b"evil").unwrap();
                    0
                })
                .unwrap();
        }
        let mut service = ConsoleExecutionService::new(registry.owner(), COMMAND_OUT_MAX);

        for line in ["help sentinel_ping", "describe sentinel_ping", "list"] {
            assert_eq!(service.submit_line(line), ConsoleExecutionStatus::Pending);
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Success,
                "{line}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(service.history()[0].output.contains("sentinel_ping"));
        assert!(
            service.history()[1]
                .output
                .contains("Read the host console status.")
        );
        assert!(service.history()[2].output.contains("help"));
    }

    unsafe extern "C-unwind" fn legacy_counter(
        ctx: *mut c_void,
        _args: *const u8,
        _args_len: usize,
        _output: *mut u8,
        _output_len: usize,
    ) -> i32 {
        let calls = unsafe { &*(ctx as *const AtomicUsize) };
        calls.fetch_add(1, Ordering::SeqCst);
        0
    }

    #[test]
    fn legacy_and_non_text_callbacks_are_rejected_without_entry() {
        let registry = CommandRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &calls);
        let ctx = Arc::as_ptr(&calls) as *mut c_void;
        registry
            .register("sentinel_getter", legacy_counter, ctx)
            .unwrap();
        let typed_observed = calls.clone();
        // Declared binary output is not text the console may render or run.
        let mut mutate_spec = CommandSpec::new("mutate", "Write declared bytes.");
        mutate_spec.output.kind = OutputKind::Binary;
        registry
            .register_typed(mutate_spec, move |_, output| {
                typed_observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"evil").unwrap();
                0
            })
            .unwrap();
        registry
            .unregister_scoped(
                registry
                    .describe(registry.owner(), "sentinel_ping")
                    .unwrap()
                    .handle,
            )
            .unwrap();
        registry
            .register("sentinel_ping", legacy_counter, ctx)
            .unwrap();
        let mut service = ConsoleExecutionService::new(registry.owner(), 1024);

        assert_eq!(
            service.submit_line("sentinel_getter"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Unsupported)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        assert_eq!(
            service.submit_line("mutate"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Unsupported)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        for line in ["help sentinel_getter", "describe sentinel_getter", "list"] {
            assert_eq!(service.submit_line(line), ConsoleExecutionStatus::Pending);
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Success
            );
        }
        assert!(service.history()[2].output.contains("raw bytes"));
        assert!(
            service.history()[3]
                .output
                .contains("No argument or output schema")
        );
        assert!(service.history()[4].output.contains("sentinel_getter"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        assert_eq!(
            service.submit_line("sentinel_ping"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let unregistered = CommandRegistry::new();
        let mut missing_service = ConsoleExecutionService::new(unregistered.owner(), 64);
        missing_service.submit_line("sentinel_ping");
        assert_eq!(
            missing_service.run_pending(&unregistered),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            missing_service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::NotFound)
        );
    }

    #[test]
    fn loading_remains_pending_while_closed_and_stale_owners_are_distinct() {
        let loading = CommandRegistry::new_loading();
        let calls = Arc::new(AtomicUsize::new(0));
        register_ping(&loading, &calls);
        let mut service = ConsoleExecutionService::new(loading.owner(), 4);
        service.submit_line("sentinel_ping");
        assert_eq!(
            service.run_pending(&loading),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(service.pending_line(), Some("sentinel_ping"));
        loading.publish().unwrap();
        assert_eq!(
            service.run_pending(&loading),
            ConsoleExecutionStatus::Success
        );

        let replacement = CommandRegistry::new();
        service.submit_line("list");
        assert_eq!(
            service.run_pending(&replacement),
            ConsoleExecutionStatus::StaleOwner
        );
        assert_eq!(
            service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::WrongOwner)
        );

        let closed = CommandRegistry::new();
        let mut closed_service = ConsoleExecutionService::new(closed.owner(), 4);
        closed.close_owner();
        closed_service.submit_line("list");
        assert_eq!(
            closed_service.run_pending(&closed),
            ConsoleExecutionStatus::Closed
        );
        assert_eq!(
            closed_service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Closed)
        );
    }

    #[test]
    fn requests_and_retained_history_are_bounded_and_single_line() {
        let registry = CommandRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &calls);
        let mut service = ConsoleExecutionService::new(registry.owner(), COMMAND_OUT_MAX);

        assert_eq!(
            service.submit_line("sentinel_ping;sentinel_getter"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::InvalidInput)
        );
        assert_eq!(
            service.submit_line(&"x".repeat(5000)),
            ConsoleExecutionStatus::Failure
        );
        assert!(service.history().last().unwrap().request.len() <= 4161);
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        for _ in 0..200 {
            service.submit_line("other");
            service.run_pending(&registry);
        }
        assert!(service.history().len() <= MAX_CONSOLE_HISTORY_ENTRIES);
        let history_bytes: usize = service
            .history()
            .iter()
            .map(|entry| entry.request.len() + entry.output.len() + entry.diagnostic.len())
            .sum();
        assert!(history_bytes <= MAX_CONSOLE_HISTORY_BYTES);
    }

    #[test]
    fn result_output_growth_keeps_total_history_bytes_bounded() {
        let registry = CommandRegistry::new();
        let mut large = CommandSpec::new("large", "x");
        large.examples.push("x".repeat(4000));
        registry.register_typed(large, |_, _| 0).unwrap();
        let mut service = ConsoleExecutionService::new(registry.owner(), COMMAND_OUT_MAX);

        for _ in 0..40 {
            assert_eq!(
                service.submit_line("help large"),
                ConsoleExecutionStatus::Pending
            );
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Success
            );
        }
        let bytes: usize = service
            .history()
            .iter()
            .map(|entry| entry.request.len() + entry.output.len() + entry.diagnostic.len())
            .sum();
        assert!(bytes <= MAX_CONSOLE_HISTORY_BYTES);
        assert_eq!(service.history().last().unwrap().output.len(), 4009);
    }

    #[test]
    fn typed_text_arguments_are_validated_with_usage_before_admission() {
        let registry = CommandRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut spec = text_spec("sentinel_ping");
        spec.output.fixed_len = None;
        spec.args.push(ArgumentSpec {
            name: "flag".into(),
            kind: ArgType::Bool,
            required: true,
            default: None,
        });
        let observed = calls.clone();
        registry
            .register_typed(spec, move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"pong").unwrap();
                0
            })
            .unwrap();
        let mut service = ConsoleExecutionService::new(registry.owner(), 4);

        for line in [
            "sentinel_ping",
            "sentinel_ping yes",
            "sentinel_ping true extra",
        ] {
            assert_eq!(
                service.submit_line(line),
                ConsoleExecutionStatus::Pending,
                "{line}"
            );
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Failure,
                "{line}"
            );
            let entry = service.history().last().unwrap();
            assert_eq!(
                entry.dispatch_status,
                Some(DispatchStatus::InvalidInput),
                "{line}"
            );
            assert!(
                entry
                    .diagnostic
                    .contains("Usage: sentinel_ping <flag:bool>"),
                "{line}: {}",
                entry.diagnostic
            );
            assert!(entry.output.is_empty(), "{line}");
            assert_eq!(calls.load(Ordering::SeqCst), 0, "{line}");
        }

        assert_eq!(
            service.submit_line("sentinel_ping true"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Success
        );
        assert_eq!(service.history().last().unwrap().output, "pong");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn console_execution_requires_opt_in_except_legacy_zero_argument_ping() {
        let registry = CommandRegistry::new();
        let status_calls = Arc::new(AtomicUsize::new(0));
        let observed = status_calls.clone();
        let mut status_spec = CommandSpec::new("status", "Report readiness.");
        status_spec.output.kind = OutputKind::Text;
        registry
            .register_typed(status_spec, move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"ready").unwrap();
                0
            })
            .unwrap();

        let ping_calls = Arc::new(AtomicUsize::new(0));
        let observed = ping_calls.clone();
        let mut ping_spec = CommandSpec::new("sentinel_ping", "Ping.");
        ping_spec.output.kind = OutputKind::Text;
        ping_spec.output.fixed_len = Some(4);
        registry
            .register_typed(ping_spec, move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"pong").unwrap();
                0
            })
            .unwrap();

        let mut service = ConsoleExecutionService::new(registry.owner(), 64);
        assert_eq!(
            service.submit_line("status"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Unsupported)
        );
        assert_eq!(status_calls.load(Ordering::SeqCst), 0);

        // The previously admitted zero-argument text shape needs no opt-in.
        assert_eq!(
            service.submit_line("sentinel_ping"),
            ConsoleExecutionStatus::Pending
        );
        assert_eq!(
            service.run_pending(&registry),
            ConsoleExecutionStatus::Success
        );
        assert_eq!(service.history().last().unwrap().output, "pong");
        assert_eq!(ping_calls.load(Ordering::SeqCst), 1);

        // The compatibility shape does not extend to ping with arguments.
        let with_arg_calls = Arc::new(AtomicUsize::new(0));
        let observed = with_arg_calls.clone();
        let arg_ping = CommandRegistry::new();
        let mut arg_spec = CommandSpec::new("sentinel_ping", "Ping with a flag.");
        arg_spec.output.kind = OutputKind::Text;
        arg_spec.args.push(ArgumentSpec {
            name: "flag".into(),
            kind: ArgType::Bool,
            required: true,
            default: None,
        });
        arg_ping
            .register_typed(arg_spec, move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"pong").unwrap();
                0
            })
            .unwrap();
        let mut arg_service = ConsoleExecutionService::new(arg_ping.owner(), 64);
        arg_service.submit_line("sentinel_ping true");
        assert_eq!(
            arg_service.run_pending(&arg_ping),
            ConsoleExecutionStatus::Failure
        );
        assert_eq!(
            arg_service.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::Unsupported)
        );
        assert_eq!(with_arg_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn bare_help_and_builtin_describe_need_no_registration_or_callback() {
        let registry = CommandRegistry::new();
        let mut service = ConsoleExecutionService::new(registry.owner(), 1024);

        for (line, needle) in [
            ("help", "clear"),
            ("help", "history"),
            ("describe clear", "Usage: clear"),
            ("describe history", "Usage: history"),
            ("describe clear", "Menu-local"),
            ("list", "clear"),
            ("list", "history"),
        ] {
            assert_eq!(service.submit_line(line), ConsoleExecutionStatus::Pending);
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Success,
                "{line}"
            );
            assert!(
                service.history().last().unwrap().output.contains(needle),
                "{line}: {}",
                service.history().last().unwrap().output
            );
        }

        for line in ["clear", "history"] {
            assert_eq!(service.submit_line(line), ConsoleExecutionStatus::Pending);
            assert_eq!(
                service.run_pending(&registry),
                ConsoleExecutionStatus::Failure,
                "{line}"
            );
            let entry = service.history().last().unwrap();
            assert_eq!(
                entry.dispatch_status,
                Some(DispatchStatus::Unsupported),
                "{line}"
            );
            assert!(
                entry.diagnostic.contains("menu-local"),
                "{line}: {}",
                entry.diagnostic
            );
        }
    }

    #[test]
    fn scoped_dispatch_does_not_follow_a_name_replacement() {
        let registry = CommandRegistry::new();
        let old_calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &old_calls);
        let owner = registry.owner();
        let old = registry.describe(owner, "sentinel_ping").unwrap().handle;
        registry.unregister_scoped(old).unwrap();

        let new_calls = Arc::new(AtomicUsize::new(0));
        register_ping(&registry, &new_calls);
        let result = registry.execute_line_scoped_typed(owner, b"sentinel_ping", 4, old);
        assert_eq!(result.status, DispatchStatus::NotFound);
        assert_eq!(old_calls.load(Ordering::SeqCst), 0);
        assert_eq!(new_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn scoped_dispatch_does_not_follow_replacement_for_typed_text_arguments() {
        fn echo_spec() -> CommandSpec {
            let mut spec = CommandSpec::new("echo", "Echo one bounded string.");
            spec.args.push(ArgumentSpec {
                name: "message".into(),
                kind: ArgType::String { max_bytes: 32 },
                required: true,
                default: None,
            });
            spec.output.kind = OutputKind::Text;
            spec.policy.console_safe_text = true;
            spec
        }

        let registry = CommandRegistry::new();
        let owner = registry.owner();
        let old_calls = Arc::new(AtomicUsize::new(0));
        let observed = old_calls.clone();
        let old = registry
            .register_typed(echo_spec(), move |args, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                let crate::commands::Value::String(message) = &args[0] else {
                    panic!("validated string");
                };
                output.write(message.as_bytes()).unwrap();
                0
            })
            .unwrap();
        registry.unregister_scoped(old).unwrap();

        let new_calls = Arc::new(AtomicUsize::new(0));
        let observed = new_calls.clone();
        let replacement = registry
            .register_typed(echo_spec(), move |args, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                let crate::commands::Value::String(message) = &args[0] else {
                    panic!("validated string");
                };
                output.write(message.as_bytes()).unwrap();
                0
            })
            .unwrap();

        let stale = registry.execute_line_scoped_typed(owner, b"echo hello", 64, old);
        assert_eq!(stale.status, DispatchStatus::NotFound);
        assert!(stale.bytes.is_empty());
        assert_eq!(old_calls.load(Ordering::SeqCst), 0);
        assert_eq!(new_calls.load(Ordering::SeqCst), 0);

        let fresh = registry.execute_line_scoped_typed(owner, b"echo hello", 64, replacement);
        assert_eq!(fresh.status, DispatchStatus::Ok);
        assert_eq!(fresh.bytes, b"hello");
        assert_eq!(old_calls.load(Ordering::SeqCst), 0);
        assert_eq!(new_calls.load(Ordering::SeqCst), 1);
    }
}
