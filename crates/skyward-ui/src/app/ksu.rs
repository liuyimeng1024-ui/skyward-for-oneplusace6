//! The KernelSU modules the data partition holds: what the system is told to
//! do with each at the next start, written where the module's own program
//! reads it.
//!
//! A recovery is where a module that keeps the system from starting is dealt
//! with: the folder under `/data/adb/modules` holds a `disable` file to leave
//! it out of the next start and a `remove` file to have it taken away, and
//! either is a file this writes or takes away. Nothing here runs a module.

use super::*;

impl App {
    /// The modules as the data partition's own program reads them.
    pub fn modules_read(&mut self, modules: Vec<Module>) {
        self.state.modules = modules;
        self.refresh();
    }

    /// Install the module the zip at `path`, from the top of `place`, holds,
    /// the modules page saying so until it is done.
    pub(super) fn install_module(&mut self, place: Place, path: String, _size: u64, now: u64) -> Vec<Effect> {
        // A module lives on the data partition, so the zip cannot be read
        // before it is open.
        if !matches!(self.state.data, Data::Open | Data::Locked { .. }) {
            self.say(self.state.lang.pick(texts::toast::OPEN_DATA_FIRST), now);
            return Vec::new();
        }
        if !path.to_ascii_lowercase().ends_with(".zip") {
            self.say(self.state.lang.pick(texts::modules::NOT_A_ZIP), now);
            return Vec::new();
        }
        self.state.module_installing = Some(path.clone());
        self.state.script_output.clear();
        self.state.module_note = None;
        self.refresh();
        // The page that asked for the zip gives way to the install's own,
        // which shows the installer's words as they come. The choosing page
        // comes off the stack rather than staying under it: going back from
        // the install should reach the modules, not the files again.
        if self.stack.len() > 1 {
            self.stack.pop();
        }
        self.open(Screen::ModuleInstalling);
        vec![Effect::InstallModule { place, path }]
    }

    /// A line the module's installer said.
    pub fn module_said(&mut self, line: String) {
        let shown = &mut self.state.script_output;
        if shown.len() == SCRIPT_LINES {
            shown.remove(0);
        }
        shown.push(line);
        self.refresh();
    }

    /// The module was installed: the page says which one it was.
    pub fn module_installed(&mut self, name: String) {
        self.state.module_installing = None;
        self.state.module_note = Some(name);
        self.refresh();
    }

    /// The module was not installed, and why.
    pub fn module_install_failed(&mut self, why: String) {
        self.state.module_installing = None;
        self.state.module_note = Some(why);
        self.refresh();
    }

    /// Turn the module at `at` on or off.
    pub(super) fn module_toggle(&mut self, at: usize) -> Vec<Effect> {
        let Some(module) = self.state.modules.get(at).cloned() else { return Vec::new() };
        let disabled = !module.disabled;
        self.state.modules[at].disabled = disabled;
        self.refresh();
        vec![Effect::ModuleDisable { id: module.id, disabled }]
    }

    /// Have the system take the module at `at` away at the next start, or
    /// keep it after all.
    pub(super) fn module_remove(&mut self, at: usize, remove: bool) -> Vec<Effect> {
        let Some(module) = self.state.modules.get(at).cloned() else { return Vec::new() };
        self.state.modules[at].removing = remove;
        self.refresh();
        vec![Effect::ModuleRemove { id: module.id, remove }]
    }
}
