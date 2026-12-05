// Host bindings for the Rust/Wasm browser controllers.
"use strict";

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
};
const icon = FreehandApp.icon;
const activityGlyph = FreehandApp.activityGlyph;
const desktop = window.freehandDesktop || null;
const MOD = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘" : "Ctrl+";
// The native page owns these instances; app.js supplies only the DOM and transport.
const composer = () => globalThis.freehandComposer;
const transcript = () => globalThis.freehandTranscript;
const sidebar = () => globalThis.freehandSidebar;
const events = () => globalThis.freehandEvents;
const view = {
  cwd: undefined, overview: null, session: null, state: null, turnStart: 0,
  filter: "", drawer: null,
  userMessages: new Set(), sending: false, sent: [], commands: [], projectsShown: 0,
  changes: null,
};
// The Rust presentation controller owns the nodes, timers, decisions and the diagnostics buffer;
// these names keep every existing caller on the page unchanged.
let presenter;
// What only this browser needs to remember: gone in a private window, and that is fine.
const recall = (key, fallback) => {
  try { return JSON.parse(localStorage.getItem(key)) ?? fallback; } catch { return fallback; }
};
const keep = (key, value) => { try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* not kept */ } };
view.next = recall("next", null);                     // the model and effort picked before there is a session

const api = FreehandApp.request;
const at = (path) => `/api/sessions/${view.session}/${path}`;

// ---- small things -------------------------------------------------------------------------------------------------
const short = (path) => FreehandApp.shortPath(path ?? null, view.overview?.home ?? null);
const plural = FreehandApp.plural;
const when = FreehandApp.when;

const toast = (text, action = null, mark = null) => presenter.toast(text, action, mark);

// For a screen reader: said once, politely (the conversation itself is not a live region, or every word of a
// streaming reply would be read out as it comes).
const announce = (text) => presenter.announce(text);

const recordDiag = (where, detail) => presenter.record_diag(where, detail);

const notice = (text, { copyDiag = false } = {}) => presenter.notice(text, copyDiag);

const guard = (fn, scoped = false) => async (...args) => {
  const load = sessionLoad;
  try {
    return await fn(...args);
  } catch (err) {
    presenter.failed(err, !scoped || load === sessionLoad);
    return undefined;
  }
};

async function copy(text, said = "copied", button = null) {
  return presenter.copy(text, said, button);
}

function applyTheme(theme = "dark") {
  return presenter.apply_theme(theme);
}

// Menus and dialogs belong to the Rust module; these names keep the page's existing callers unchanged.
const dialogs = FreehandApp.dialogs;
const closeMenus = () => dialogs.closeMenus();
const popMenu = (anchor, rows, cls = "") => dialogs.popMenu(anchor, rows, cls);
const watchMenu = (pop, anchor) => dialogs.watchMenu(pop, anchor);
const toggleMenuClosed = (anchor) => dialogs.toggleMenuClosed(anchor);
const openDialog = (build, cls = "") => dialogs.openDialog(build, cls);
const choose = (title, text, options) => dialogs.choose(title, text, options);
const askText = (title, text, value = "", options = {}) => dialogs.askText(title, text, value, options);
const confirmDialog = (title, text, action, options = {}) =>
  dialogs.confirmDialog(title, text, action, options);

// ---- dialogs ------------------------------------------------------------------------------------------------------
const dialog = $("dialog");
let dialogResolve = null;
dialogs.bind((anchor) => { view.menuFrom = anchor; }, (resolve) => { dialogResolve = resolve; });

// File actions, previews, the drawer and changes belong to the Rust module; these names keep every page caller.
const previews = FreehandApp.previews;
const changeView = FreehandApp.changes;
const fileMenu = (anchor, sid, path, extra = []) => previews.fileMenu(anchor, sid, path, extra);
const fileClick = (event) => previews.fileClick(event);
const viewPicture = (event) => previews.viewPicture(event);
const showPicture = (url, title) => previews.showPicture(url, title);
const bindReplyImages = (node) => previews.bindReplyImages(node);
const previewFile = (sid, path) => previews.previewFile(sid, path);
const openDrawer = (kind, title, tools, body) => previews.openDrawer(kind, title, tools, body);
const closeDrawer = () => previews.closeDrawer();
const setChanges = (data) => changeView.setChanges(data);
const refreshChanged = () => changeView.refreshChanged();
const refreshChangedSoon = () => changeView.refreshChangedSoon();
const showChanges = (commit = null, to = null, background = false) => changeView.showChanges(commit, to, background);
const undo = () => changeView.undo();
const rewind = (n, text) => changeView.rewind(n, text);
const branch = (n) => changeView.branch(n);
const pickRewind = () => changeView.pickRewind();
const showContext = () => changeView.showContext();

// ---- the conversation ---------------------------------------------------------------------------------------------
const log = $("log");
// Following the newest lines until the person scrolls up, by any amount; back at the bottom, following again.
const nearBottom = () => presenter.near_bottom();
const syncLatest = () => presenter.sync_latest();
const toBottom = () => presenter.to_bottom();
const followScroll = () => presenter.follow_scroll();
const setWorking = (on) => presenter.set_working(on);
const latest = () => presenter.latest();

const show = (ev) => presenter.show(ev);

// A turn ended in session *id*: while the person is elsewhere the Dock (or taskbar) says so, and with notifications
// on, the system does; a click on it brings the window up on that session.
const ended = (id, title, body) => presenter.ended(id, title, body);

const drawHistory = (history, busy = false) => presenter.draw_history(history, busy);

// Toolbars and images have state of their own: keep focus, loaded pixels and pending requests as tokens arrive.
const renderMarkdown = (node, text) => presenter.render_markdown(node, text);

// Keep a character at the same screen height when wrapping changes, not merely the old scrollTop in pixels.
const readingPosition = () => presenter.reading_position();
const restoreReading = (position) => presenter.restore_reading(position);


const initPanelResize = () => presenter.init_panel_resize();

// ---- state: the header, the composer's bar ------------------------------------------------------------------------
// One button: send; while the model works and the input is empty, stop. With something typed it sends that to the
// model as it works (steering it where the service can, else for its next step).
const syncComposerState = (state = view.state) => presenter.sync_composer_state(state);

const setState = (state) => presenter.set_state(state);

// The tab's title: the session's, after a mark while a session works (● ) or one finished unseen (✓ ).
const drawTitle = () => presenter.draw_title();

// The model chip, its name helpers, the picker and its requests belong to the Rust module. The page keeps these
// names, and the live `view` fields they read, until app.js is Wasm too.
const modelControls = new FreehandApp.ModelControls({
  view, setState, loadOverview, toast, withCwd: (path) => withCwd(path), keep, recall, guard, mod: MOD,
});
const modelLabel = (id) => modelControls.label(String(id || ""));
const modelSource = (id) => modelControls.source(String(id || ""));
const modelLogo = (name, redraw) => modelControls.logo(String(name || ""), redraw);
const drawModel = () => modelControls.draw();

// *still*: the same page drawn again in place (after Settings changed), not a new session arriving: it does not write
// itself again
const welcome = (still = false) => presenter.welcome(still);

// ---- sessions -----------------------------------------------------------------------------------------------------
// The sequence lives in Rust; these names are the temporary seam its callers still use.
const sessions = new FreehandApp.SessionController(view, {
  notice, show, setState, drawHistory, setWorking, closeDrawer, markSeen,
  refreshChanged: () => refreshChanged(), loadCommands, loadOverview, drawSessions,
  welcome, toBottom, hidePopup, choose, recordDiag,
  cancelRewind: () => {
    if (dialog.open && dialog.classList.contains("rewind-dialog")) dialogResolve?.(null);
  },
});
const locationBody = () => JSON.parse(sessions.location_body());
const withCwd = (path) => sessions.with_cwd(path);
// Read as a value by guards and drawer requests; the counter itself belongs to the controller.
Object.defineProperty(globalThis, "sessionLoad", { get: () => sessions.load() });

function saveDrafts() { sessions.save_drafts(); }
function keepDraft() { sessions.keep_draft(); }
function putInInput(text) { sessions.put_in_input(text); }
function clearSession(loading = false) { sessions.clear_session(Boolean(loading)); }
function openSession(id, carry = false) { return sessions.open_session(id, Boolean(carry)); }
function ensureSession() { return sessions.ensure_session(); }

// ---- the composer -------------------------------------------------------------------------------------------------
const input = $("input");

// ↑ and ↓ go through what you sent, as in a shell and in the terminal: this session's messages first (read back from
// the session, so in any browser), then what this browser sent in other sessions. Past the newest, ↓ brings back
// what you were typing.
// What the page puts in the input, and its menu, history and commands, are Rust's (`crates/freehand-web/src/composer*`);
// these names stay until the rest of the page is Wasm too.
function setInput(text, caret = text.length) {
  window.freehandSuggestions?.editing();
  composer().set_input(text, caret);
}

async function attachStored(names) {
  await composer().attach_stored(names);
}

function hidePopup() {
  composer()?.hide_popup();
}

function copyLast() {
  composer().copy_last();
}

function help() {
  composer().help();
}

const COMMANDS = FreehandApp.composerCommands;

function runCommand(text) {
  return composer().run_command(text);
}

// ---- model and effort ---------------------------------------------------------------------------------------------
// The picker, its favorites, the scoped requests and the chip above the composer belong to the Rust module.
// These names keep the page's commands, state setter and workbench callers unchanged.
const syncModels = () => modelControls.sync();
const prefetchModels = () => modelControls.prefetch();
const modelsContext = () => modelControls.context();
const pickModelAndEffort = () => modelControls.pick();
const pickEffort = (anchor) => modelControls.pickEffort(anchor);



// ---- settings -----------------------------------------------------------------------------------------------------
// The Settings window's whole controller (dialog, sections, requests, confirmations) is Rust. These are the
// page's own services it still calls; they are the adapter to remove when the last lexical caller goes.
const brandTile = (names, initial) => {
  const tile = el("span", "svc-mark");
  tile.setAttribute("aria-hidden", "true");
  const fill = () => {
    let logo = null;
    for (const n of names) if (n && (logo = modelLogo(n, fill))) break;
    tile.replaceChildren(logo || el("span", "initial", initial));
    tile.classList.toggle("has-logo", Boolean(logo));
  };
  fill();
  return tile;
};
// the brand of a service as the icon catalog names it: ChatGPT is OpenAI's, Anthropic shows Claude's spark (what
// people know it by), a mainland endpoint its maker's
// Kimi's coloured mark has a black K lost on a dark page: Moonshot's one-colour mark takes the text's colour
const serviceBrand = (id) => ({ chatgpt: "openai", anthropic: "claude", kimi: "moonshot", "kimi-cn": "moonshot" })[id]
  || String(id || "").replace(/-cn$/, "");
// a service's tile: its brand, with the service named on it for styles that want it
function serviceTile(id, initial) {
  const tile = brandTile([serviceBrand(id)], initial);
  tile.classList.add(`svc-${id}`);
  return tile;
}
const settingsHost = {
  snapshot: () => ({
    session: view.session, state: view.state, ready: Boolean(view.overview && view.overview.ready),
    settings_url: withCwd("/api/settings"), location: locationBody(),
  }),
  toast: (text) => toast(text),
  copy: (text, said) => copy(text, said),
  short: (path) => short(path),
  setNotify: (value) => { view.notify = value; },
  setState: (state) => setState(state),
  saved: (data) => {
    if (data?.values) view.notify = data.values.notify;
    loadOverview().then(() => { if (!view.session) log.replaceChildren(welcome(true)); });
  },
  keepDrafts: () => { keepDraft(); saveDrafts(); },
};
// Temporary lexical aliases: other scripts and the page's wiring still name these functions.
const openSettings = (tab = null, adding = null) =>
  FreehandApp.openSettings(tab, adding, settingsHost);
function connect(which) {
  openSettings("account", which === "more" || !which ? "pick" : which);
}

presenter = new FreehandApp.PagePresentation(view, desktop, log, {
  openSession: (id) => guard(openSession)(id),
  connect, pickProject: (anchor) => pickProject(anchor), serviceTile, bindReplyImages,
  syncModels, prefetchModels, drawModel, setChanges, sessionGroups: (data) => sessionGroups(data),
  composer, transcript, events, sidebar,
  sessionMenu: (id, title, flags, anchor, extra) => sessionMenu(id, title, flags, anchor, extra),
  undo: () => undo(), pickRewind: () => pickRewind(), showContext: () => showContext(),
  copyLast: () => copyLast(), loadOverview: () => loadOverview(),
});

previews.bind(view, {
  load: () => sessionLoad,
  toast,
  notice,
  recordDiag,
  copy,
  readingPosition,
  restoreReading,
  drawSideButtons,
  setState,
  drawHistory,
  attachStored,
  keepDraft,
  loadOverview,
  openSession,
});

// ---- wiring -------------------------------------------------------------------------------------------------------
$("more").append(icon("moreVertical"));
$("attach").append(icon("plus"));
$("new").prepend(icon("plus"));
$("drawer-close").append(icon("close"));
$("settings").prepend(icon("gear"));
const NEW_KEY = desktop ? `${MOD}N` : `⇧${MOD}O`;
$("new").querySelector("kbd").textContent = NEW_KEY;
if (desktop) document.documentElement.classList.add("desktop", desktop.platform === "darwin" ? "mac" : "other");

// The Rust composer owns input, menu keys, history, IME, paste and both browser and native drops.
const stop = () => {
  composer()?.stop();
};
$("new").addEventListener("click", () => {
  $("app").classList.remove("nav"); drawSideButtons(); clearSession();
});

// The sidebar: the Rust module owns its box, buttons, rows and search; these names keep the page's callers.
const app = $("app");
const sideOver = () => projects.sideOver();
const toggleSide = () => projects.toggleSide();
function drawSideButtons() { projects.drawSideButtons(); }
$("settings").addEventListener("click", () => openSettings());
$("drawer-close").addEventListener("click", closeDrawer);
$("latest").addEventListener("click", latest);
const filterSessions = () => projects.search(true);
for (const node of [log, $("drawer-body")]) {
  node.addEventListener("click", fileClick);
  node.addEventListener("contextmenu", fileClick);
}
log.addEventListener("scroll", followScroll);
window.freehandTimeline = new FreehandApp.PageTimeline(log, () => presenter.leave_bottom());
for (const node of [log, $("drawer-body")]) {
  node.addEventListener("click", (event) => presenter.code_action(event));
}
$("more").addEventListener("click", () => presenter.more_menu());


// ---- the sidebar and projects -------------------------------------------------------------------------------------
// The rows, folds, search, menus and project switching live in the Rust module (`app_sidebar_wasm`). These
// names are the direct aliases the page's remaining callers and the startup hooks still use.
const seen = (() => {
  try { return JSON.parse(localStorage.getItem("freehand.seen") || "{}"); } catch { return {}; }
})();
const projects = new FreehandApp.Projects({
  view, api, icon, popMenu, closeMenus, toggleMenuClosed, watchMenu, toast, guard, recall, keep, seen,
  plural, short, when, copy, choose, askText, confirmDialog, sidebar, composer, desktop, modKey: MOD,
  openSession, clearSession, setState, setInput, drawTitle, syncComposerState, syncModels, prefetchModels,
  applyTheme, drawModel, ended, withCwd, closeDrawer,
});
function loadOverview(cwd, current) { return projects.loadOverview(cwd, current ?? null); }
function loadCommands(cwd = view.cwd) { return projects.loadCommands(cwd); }
const sessionGroups = (data) => projects.sessionGroups(data);
function drawSessions() { projects.drawSessions(); }
function markSeen(id, at) { return projects.markSeen(id, at); }
const unmarkSeen = (id, at) => projects.unmarkSeen(id, at);
const showArchived = (p) => projects.showArchived(p);
const flagSession = (id, name, on, undone = false) => projects.flagSession(id, name, on, undone);
const renameSession = (id, title) => projects.renameSession(id, title);
const sessionMenu = (id, title, flags, anchor, extra) =>
  projects.sessionMenu(id, title, flags ?? {}, anchor ?? $("more"), extra ?? []);
const pickProject = (anchor) => projects.pickProject(anchor);
const openFolder = (folder) => projects.openFolder(folder);
const newConversation = () => projects.newConversation();
const addProject = (folder) => projects.addProject(folder);

initPanelResize();

// ---- keys, find and the quick switcher ----------------------------------------------------------------------------
// The palette, the conversation find bar and the general shortcut router are Rust's (`app_commands_wasm`). The page
// keeps the names its other scripts call and the host object that lends the services they use.
const commands = () => globalThis.freehandCommands;
function commandPalette() { commands().openPalette(); }
function openFind() { commands().openFind(); }
const commandsHost = {
  view,
  commands: COMMANDS,
  searchUrl: (q) => withCwd(`/api/search?q=${encodeURIComponent(q)}`),
  openSession: (id) => guard(openSession)(id),
  openFolder: (path) => guard(openFolder)(path),
  filterSessions,
  showArchived: () => showArchived(view.overview?.no_project),
  newConversation: () => newConversation(),
  runCommand: (name) => runCommand(name),
  clearSession: () => clearSession(),
  openSettings: () => openSettings(),
  toggleSide: () => toggleSide(),
  sidebarOver: () => app.classList.contains("nav") && sideOver(),
  closeSidebarOverlay: () => { app.classList.remove("nav"); drawSideButtons(); },
  closeDrawer: () => closeDrawer(),
  stop: () => stop(),
  help: () => help(),
  syncLatest: () => syncLatest(),
  openWorkbench: (value) => window.freehandWorkbench?.open(value),
  addProject: (folder) => addProject(folder),
};

// The desktop app has no find of its own; the browser's does not open folded work. `app_commands_wasm` walks the
// transcript, marks matches with the CSS highlight API, opens their fold and scrolls every clipping edge into view.
// The application menu's items route through the same Rust adapter.

FreehandApp.start(view, desktop, {
  load: () => sessionLoad,
  loadOverview,
  openSession,
  clearSession,
  drawSessions,
  notice,
  settingsPath: () => withCwd("/api/settings"),
});

window.freehandSuggestions = new FreehandApp.Suggestions({
  session: () => view.session,
  state: () => view.state,
  popupItems: () => composer()?.popup_items() || 0,
  filePending: () => composer()?.file_pending() || false,
  attachments: () => Boolean(composer()?.has_attachments()),
  setInput: (text) => setInput(text),
});
