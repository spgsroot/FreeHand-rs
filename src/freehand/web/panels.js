// The page shell stays in app.js; the Rust module owns the header tools, side panel tabs, Git and
// script actions and the terminal dock. This file only hands the page's bindings to that module.
(() => {
  const panels = new FreehandApp.Panels({
    view, api, icon, popMenu, closeMenus, toggleMenuClosed, watchMenu,
    askText, confirmDialog, openDialog, toast, guard, recall, keep, plural, short,
    ensureSession, showChanges, closeDrawer,
  });
  window.freehandPanels = {
    drawTabs: (kind) => panels.drawTabs(kind ?? null),
    openPanel: (key) => panels.openPanel(key),
    togglePanel: () => panels.togglePanel(),
    terminal: {
      show: () => panels.terminalShow(),
      hide: () => panels.terminalHide(),
      toggle: () => panels.terminalToggle(),
      start: (command = null, name = null) => panels.terminalStart(command, name),
      sessionChanged: () => panels.terminalSessionChanged(),
    },
    refresh: () => panels.refresh(),
    summary: () => panels.summary(),
  };
})();
