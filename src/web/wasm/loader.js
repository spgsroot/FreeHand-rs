import init, {
  ModelControls, OpenKind, PageCommands, PageEvents, PagePresentation, PageTimeline, Panels, Projects,
  SessionController, Sidebar, Suggestions, WorkbenchShell,
  app_activity_glyph, app_ask_text, app_bind_reply_images, app_branch, app_choose, app_close_drawer,
  app_close_menus, app_confirm_dialog, app_dialogs_bind, app_draw_file_preview, app_file_action, app_file_click,
  app_file_menu, app_file_size, app_icon, app_leave_menu, app_open_dialog, app_open_drawer, app_panel_empty,
  app_pick_rewind, app_pop_menu, app_preview_file, app_previews_bind, app_refresh_changed, app_refresh_changed_soon,
  app_request, app_rewind, app_set_changes, app_show_changes, app_show_context, app_show_picture, app_start,
  app_toggle_menu_closed, app_try_again, app_undo, app_view_picture, app_watch_menu,
  app_at_work, app_base_name, app_cap, app_duration, app_effort_name, app_plural, app_short_path, app_tokens, app_when,
  composer_command_rows, model_rows, notification_route, render_settings,
  apply_clear_session_url, apply_open_session_url, clear_session_url, code_block, diff_html,
  boot_page, favicon_fallback, file_icon, freehandLanguage, freehandOutline, freehandPen, freehandWelcomeMotion,
  markdown, open_session_url, settings_open, validate_shortcut, workbench_default_key, workbench_default_key_actions,
  workbench_panel_label, workbench_panel_tabs, workbench_section_count, workbench_sections,
} from "/wasm/freehand_web.js";

const status = (globalThis.freehandWasm = { ready: false, version: null, error: null });

try {
  await init();
  Object.assign(globalThis, {
    markdown,
    codeBlock: code_block,
    diffHtml: diff_html,
    faviconFallback: favicon_fallback,
    fileIcon: file_icon,
  });
  globalThis.FreehandSidebar = Sidebar;
  globalThis.FreehandSettings = { render: render_settings, validateShortcut: validate_shortcut };
  globalThis.FreehandModelRows = { rows: model_rows };
  globalThis.FreehandNotifications = { route: notification_route };
  globalThis.FreehandWorkbench = {
    Shell: WorkbenchShell,
    OpenKind,
    sections: workbench_sections,
    panelTabs: workbench_panel_tabs,
    panelLabel: workbench_panel_label,
    sectionCount: workbench_section_count,
    defaultKey: workbench_default_key,
    defaultKeyActions: workbench_default_key_actions,
    openSessionUrl: open_session_url,
    clearSessionUrl: clear_session_url,
    applyOpenSessionUrl: apply_open_session_url,
    applyClearSessionUrl: apply_clear_session_url,
  };
  globalThis.FreehandApp = {
    activityGlyph: app_activity_glyph,
    icon: app_icon,
    request: app_request,
    start: app_start,
    atWork: app_at_work,
    baseName: app_base_name,
    cap: app_cap,
    duration: app_duration,
    effortName: app_effort_name,
    plural: app_plural,
    shortPath: app_short_path,
    tokens: app_tokens,
    when: app_when,
    openSettings: settings_open,
    ModelControls,
    PageCommands,
    PageEvents,
    PagePresentation,
    PageTimeline,
    Panels,
    Projects,
    SessionController,
    Suggestions,
    composerCommands: composer_command_rows(),
    dialogs: {
      bind: app_dialogs_bind,
      closeMenus: app_close_menus,
      leaveMenu: app_leave_menu,
      popMenu: app_pop_menu,
      watchMenu: app_watch_menu,
      toggleMenuClosed: app_toggle_menu_closed,
      openDialog: app_open_dialog,
      choose: app_choose,
      askText: app_ask_text,
      confirmDialog: app_confirm_dialog,
    },
    previews: {
      bind: app_previews_bind,
      fileSize: app_file_size,
      fileAction: app_file_action,
      fileMenu: app_file_menu,
      fileClick: app_file_click,
      viewPicture: app_view_picture,
      showPicture: app_show_picture,
      bindReplyImages: app_bind_reply_images,
      previewFile: app_preview_file,
      drawFilePreview: app_draw_file_preview,
      openDrawer: app_open_drawer,
      panelEmpty: app_panel_empty,
      closeDrawer: app_close_drawer,
    },
    changes: {
      setChanges: app_set_changes,
      refreshChanged: app_refresh_changed,
      refreshChangedSoon: app_refresh_changed_soon,
      showChanges: app_show_changes,
      undo: app_undo,
      rewind: app_rewind,
      tryAgain: app_try_again,
      branch: app_branch,
      pickRewind: app_pick_rewind,
      showContext: app_show_context,
    },
  };
  Object.assign(globalThis, { freehandLanguage, freehandOutline, freehandPen, freehandWelcomeMotion });
  // WebAssembly closures cannot see a method receiver.
  await boot_page({
    getItem: (call) => function (key) { return call(this, String(key)); },
    setItem: (call) => function (key, value) { return call(this, String(key), String(value)); },
    removeItem: (call) => function (key) { return call(this, String(key)); },
  }, status);
} catch (error) {
  status.error = String(error);
  const notice = document.getElementById("notice");
  notice.textContent = "Freehand's browser renderer could not start. Reload the page to try again.";
  notice.hidden = false;
  console.error(error);
}
