//! Host-side browser over copied command metadata.
//!
//! The browser retains no registry, handler, admission, or execution access. Callers
//! supply a registry per operation, the selected owner is checked against it, and
//! discovery uses only list, describe, and help. Selection is scoped by handle, so a
//! retired registration is never confused with a same-name replacement.

use sentinel_plugin_abi::COMMAND_OUT_MAX;

use super::{
    CommandDescription, CommandPage, CommandRegistry, CommandResult, ConsoleError, DispatchStatus,
    ListCursor, OwnerSession, ScopedCommandHandle,
};

const DEFAULT_PAGE_LIMIT: usize = 128;
// Retained page cursors use the registry's maximum page length as their bound.
const MAX_HISTORY_ENTRIES: usize = 128;

/// Copied-metadata browser with explicit owner selection and scoped selection.
#[derive(Clone, Debug)]
pub struct CommandBrowser {
    page_limit: usize,
    budget: usize,
    owners: Vec<(OwnerSession, String)>,
    owner: Option<OwnerSession>,
    page: CommandPage,
    current_cursor: Option<ListCursor>,
    history: Vec<Option<ListCursor>>,
    selected_handle: Option<ScopedCommandHandle>,
    selected_name_text: Option<String>,
    description: Option<CommandDescription>,
    help_result: Option<CommandResult>,
    error: Option<ConsoleError>,
}

struct FetchedPage {
    page: CommandPage,
    effective_cursor: Option<ListCursor>,
    restarted: bool,
}

fn console_error(status: DispatchStatus, diagnostic: &str) -> ConsoleError {
    ConsoleError {
        status,
        diagnostic: diagnostic.to_owned(),
        argument: None,
        span: None,
    }
}

fn fetch_detail(
    registry: &CommandRegistry,
    owner: OwnerSession,
    name: &str,
    budget: usize,
    expected: ScopedCommandHandle,
) -> Result<(CommandDescription, CommandResult), ConsoleError> {
    let help = registry.help(owner, name, budget);
    let description = registry.describe(owner, name)?;
    if description.handle != expected {
        return Err(console_error(
            DispatchStatus::NotFound,
            "Command registration has changed.",
        ));
    }
    Ok((description, help))
}

impl CommandBrowser {
    /// Creates an empty browser storing the limits later passed to list and help.
    pub fn new(page_limit: usize, budget: usize) -> Self {
        Self {
            page_limit,
            budget,
            owners: Vec::new(),
            owner: None,
            page: CommandPage {
                commands: Vec::new(),
                next: None,
            },
            current_cursor: None,
            history: Vec::new(),
            selected_handle: None,
            selected_name_text: None,
            description: None,
            help_result: None,
            error: None,
        }
    }

    /// Replaces labels without choosing an owner; a surviving selection is preserved.
    pub fn set_owners(&mut self, owners: Vec<(OwnerSession, String)>) {
        let keep = self
            .owner
            .is_some_and(|owner| owners.iter().any(|(candidate, _)| *candidate == owner));
        self.owners = owners;
        if !keep {
            self.owner = None;
            self.clear_content();
        }
    }

    /// Returns the owner labels supplied to `set_owners`.
    pub fn owners(&self) -> &[(OwnerSession, String)] {
        &self.owners
    }

    /// Selects a listed owner, clearing displayed content when the owner changes.
    pub fn select_owner(&mut self, owner: OwnerSession) -> bool {
        if !self.owners.iter().any(|(candidate, _)| *candidate == owner) {
            return false;
        }
        if self.owner == Some(owner) {
            return true;
        }
        self.owner = Some(owner);
        self.clear_content();
        true
    }

    /// Returns the explicitly selected owner, if any.
    pub fn owner(&self) -> Option<OwnerSession> {
        self.owner
    }

    /// Returns the currently displayed copied page.
    pub fn page(&self) -> &CommandPage {
        &self.page
    }

    /// Returns the selected command name from the current page row, if selected.
    pub fn selected_name(&self) -> Option<&str> {
        self.selected_name_text.as_deref()
    }

    /// Returns the copied description for the selected scoped handle, if loaded.
    pub fn description(&self) -> Option<&CommandDescription> {
        self.description.as_ref()
    }

    /// Returns copied help for the selected handle, including an overflow result.
    pub fn help(&self) -> Option<&CommandResult> {
        self.help_result.as_ref()
    }

    /// Returns the last stored browser or registry error, if any.
    pub fn error(&self) -> Option<&ConsoleError> {
        self.error.as_ref()
    }

    /// Reloads the current page, preserving selection only for the same handle.
    pub fn refresh(&mut self, registry: &CommandRegistry) -> Result<(), ConsoleError> {
        let owner = self.check_selected_owner(registry)?;
        let fetched = match self.fetch_page(registry, owner, self.current_cursor.as_ref()) {
            Ok(fetched) => fetched,
            Err(error) => {
                self.clear_content();
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        self.finish_page_load(registry, owner, fetched)
    }

    /// Resets to the first page and reloads it.
    pub fn first_page(&mut self, registry: &CommandRegistry) -> Result<(), ConsoleError> {
        self.check_selected_owner(registry)?;
        self.current_cursor = None;
        self.history.clear();
        self.refresh(registry)
    }

    /// Advances one page, or refreshes the final page when there is no next page.
    pub fn next_page(&mut self, registry: &CommandRegistry) -> Result<(), ConsoleError> {
        let owner = self.check_selected_owner(registry)?;
        let Some(next) = self.page.next.clone() else {
            return self.refresh(registry);
        };
        let previous_cursor = self.current_cursor.clone();
        let fetched = match self.fetch_page(registry, owner, Some(&next)) {
            Ok(fetched) => fetched,
            Err(error) => {
                self.clear_content();
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        let effective_cursor = fetched.effective_cursor.clone();
        if !fetched.restarted {
            self.push_history(previous_cursor);
            self.current_cursor = effective_cursor;
        }
        self.finish_page_load(registry, owner, fetched)
    }

    /// Returns one page, or refreshes the first page when history is empty.
    pub fn previous_page(&mut self, registry: &CommandRegistry) -> Result<(), ConsoleError> {
        let owner = self.check_selected_owner(registry)?;
        let Some(previous) = self.history.last().cloned() else {
            return self.refresh(registry);
        };
        let fetched = match self.fetch_page(registry, owner, previous.as_ref()) {
            Ok(fetched) => fetched,
            Err(error) => {
                self.clear_content();
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        if !fetched.restarted {
            self.history.pop();
            self.current_cursor = previous;
        }
        self.finish_page_load(registry, owner, fetched)
    }

    /// Selects a name only from the current page and loads its scoped detail.
    ///
    /// Help is fetched before describe, and the described handle must match the
    /// page row. A matching describe stores help even when its status is overflow
    /// or bounds, so the caller can inspect `help().status` and required capacity.
    pub fn select_name(
        &mut self,
        registry: &CommandRegistry,
        name: &str,
    ) -> Result<(), ConsoleError> {
        let owner = self.check_selected_owner(registry)?;
        let Some(row) = self
            .page
            .commands
            .iter()
            .find(|command| command.name == name)
            .cloned()
        else {
            self.clear_selection();
            let error = console_error(DispatchStatus::NotFound, "Command was not found.");
            self.error = Some(error.clone());
            return Err(error);
        };
        match fetch_detail(registry, owner, &row.name, self.budget, row.handle) {
            Ok((description, help)) => {
                self.selected_handle = Some(row.handle);
                self.selected_name_text = Some(row.name);
                self.description = Some(description);
                self.help_result = Some(help);
                self.error = None;
                Ok(())
            }
            Err(error) => {
                self.clear_selection();
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn check_selected_owner(
        &mut self,
        registry: &CommandRegistry,
    ) -> Result<OwnerSession, ConsoleError> {
        let Some(owner) = self.owner else {
            let error = console_error(DispatchStatus::WrongOwner, "No command owner is selected.");
            self.error = Some(error.clone());
            return Err(error);
        };
        if owner != registry.owner() {
            self.clear_content();
            let error = console_error(
                DispatchStatus::WrongOwner,
                "Command owner/session mismatch.",
            );
            self.error = Some(error.clone());
            return Err(error);
        }
        Ok(owner)
    }

    fn fetch_page(
        &self,
        registry: &CommandRegistry,
        owner: OwnerSession,
        cursor: Option<&ListCursor>,
    ) -> Result<FetchedPage, ConsoleError> {
        match registry.list(owner, cursor, self.page_limit, self.budget) {
            Ok(page) => Ok(FetchedPage {
                page,
                effective_cursor: cursor.cloned(),
                restarted: false,
            }),
            Err(error) if error.status == DispatchStatus::StaleCursor => {
                let page = registry.list(owner, None, self.page_limit, self.budget)?;
                Ok(FetchedPage {
                    page,
                    effective_cursor: None,
                    restarted: true,
                })
            }
            Err(error) => Err(error),
        }
    }

    fn finish_page_load(
        &mut self,
        registry: &CommandRegistry,
        owner: OwnerSession,
        fetched: FetchedPage,
    ) -> Result<(), ConsoleError> {
        if fetched.restarted {
            self.history.clear();
            self.current_cursor = None;
            self.clear_selection();
            self.page = fetched.page;
            self.error = None;
            return Ok(());
        }
        self.page = fetched.page;
        self.error = None;
        self.reload_selection(registry, owner)
    }

    fn reload_selection(
        &mut self,
        registry: &CommandRegistry,
        owner: OwnerSession,
    ) -> Result<(), ConsoleError> {
        let Some(handle) = self.selected_handle else {
            return Ok(());
        };
        let Some(row) = self
            .page
            .commands
            .iter()
            .find(|command| command.handle == handle)
            .cloned()
        else {
            self.clear_selection();
            return Ok(());
        };
        match fetch_detail(registry, owner, &row.name, self.budget, handle) {
            Ok((description, help)) => {
                self.selected_name_text = Some(row.name);
                self.description = Some(description);
                self.help_result = Some(help);
                Ok(())
            }
            Err(error) => {
                self.clear_selection();
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn push_history(&mut self, cursor: Option<ListCursor>) {
        if self.history.len() >= MAX_HISTORY_ENTRIES {
            self.history.remove(0);
        }
        self.history.push(cursor);
    }

    fn clear_selection(&mut self) {
        self.selected_handle = None;
        self.selected_name_text = None;
        self.description = None;
        self.help_result = None;
    }

    fn clear_content(&mut self) {
        self.page = CommandPage {
            commands: Vec::new(),
            next: None,
        };
        self.current_cursor = None;
        self.history.clear();
        self.clear_selection();
        self.error = None;
    }
}

impl Default for CommandBrowser {
    fn default() -> Self {
        Self::new(DEFAULT_PAGE_LIMIT, COMMAND_OUT_MAX)
    }
}
