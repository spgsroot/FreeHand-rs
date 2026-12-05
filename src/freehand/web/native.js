// The bridge from app.js's lexical controller to the Rust event adapter. The adapter decides and
// listens; this file only lends it the page's state and callbacks.
(() => {
  globalThis.freehandRenderMarkdown = (node, source) => renderMarkdown(node, source);
  globalThis.freehandIcon = (name) => icon(name);
  const page = {
    view,
    nearBottom, toBottom, syncLatest, setState, loadOverview, refreshChanged, refreshChangedSoon,
    notice, announce, ended, toast, clearSession, setChanges,
    copy, rewind, showChanges, viewPicture, ensureSession, syncComposerState,
    pickModelAndEffort,
    pickEffort: () => pickEffort($("model")),
    undo,
    pickRewind,
    showContext,
    renameCurrent: () => (view.session ? renameSession(view.session, view.state.title) : null),
    flagCurrent: (name) => (
      view.session ? flagSession(view.session, name, !view.state?.[name]) : null),
    exportSession: () => { if (view.session) location.href = at("export"); },
    openSettings: (tab) => openSettings(tab),
    openDialog: (build) => openDialog(build),
    commands: () => view.commands,
    workdir: () => view.state?.cwd || view.cwd,
    desktop: () => Boolean(desktop),
    editingSuggestion: () => window.freehandSuggestions?.editing(),
    acceptSuggestion: () => Boolean(window.freehandSuggestions?.accept()),
    cancelSuggestion: () => {
      const hint = $("next-question");
      if (!hint || hint.hidden) return false;
      window.freehandSuggestions?.cancel();
      return true;
    },
    pathFor: (file) => (desktop && desktop.pathFor ? desktop.pathFor(file) : ""),
  };
  const events = new FreehandApp.PageEvents(log, page);
  globalThis.freehandEvents = events;
  globalThis.freehandTranscript = events.transcript();
  globalThis.freehandComposer = events.composer();
  window.freehandSidebar = new FreehandSidebar(JSON.stringify(seen));
  window.freehandSidebar.set_view(view.session, document.hidden);
  globalThis.freehandCommands = new FreehandApp.PageCommands(commandsHost);
  syncComposerState(view.state);
})();
