/* @ts-self-types="./freehand_web.d.ts" */

/**
 * The composer, bound to the page's `#composer` markup and the host's transport.
 */
export class Composer {
    static __wrap(ptr) {
        const obj = Object.create(Composer.prototype);
        obj.__wbg_ptr = ptr;
        ComposerFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        ComposerFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_composer_free(ptr, 0);
    }
    /**
     * One SSE event, for the parts the composer owns: queue changes, delivered and returned messages.
     * @param {any} event
     */
    apply_event(event) {
        const ret = wasm.composer_apply_event(this.__wbg_ptr, event);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Starts reading the chosen files into the input; files a browser cannot open stay as failed chips.
     * @param {any} files
     * @param {boolean} as_paths
     */
    attach_files(files, as_paths) {
        const ret = wasm.composer_attach_files(this.__wbg_ptr, files, as_paths);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Reads images kept with the session back into the input, as a rewind does.
     * @param {any} names
     * @returns {Promise<void>}
     */
    attach_stored(names) {
        const ret = wasm.composer_attach_stored(this.__wbg_ptr, names);
        return ret;
    }
    bring_draft() {
        const ret = wasm.composer_bring_draft(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Switches the conversation while keeping the input: the current draft moves to the new key
     * instead of the old key being restored (the page's `openSession(id, carry = true)`).
     * @param {string | null} [session]
     * @param {string | null} [cwd]
     */
    carry_session(session, cwd) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = isLikeNone(session) ? 0 : passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = isLikeNone(cwd) ? 0 : passStringToWasm0(cwd, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.composer_carry_session(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    copy_last() {
        const ret = wasm.composer_copy_last(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Whether the store holds a draft for `key`, including the open input.
     * The current draft for the workbench's draft export: text, images and files as attached so far.
     * @returns {string}
     */
    draft_json() {
        let deferred2_0;
        let deferred2_1;
        try {
            const ret = wasm.composer_draft_json(this.__wbg_ptr);
            var ptr1 = ret[0];
            var len1 = ret[1];
            if (ret[3]) {
                ptr1 = 0; len1 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred2_0 = ptr1;
            deferred2_1 = len1;
            return getStringFromWasm0(ptr1, len1);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * @returns {string}
     */
    draft_key() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.composer_draft_key(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {number}
     */
    failed_attachments() {
        const ret = wasm.composer_failed_attachments(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Whether a file mention is waiting for the server.
     * @returns {boolean}
     */
    file_pending() {
        const ret = wasm.composer_file_pending(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Whether the draft has images, files or a read still in flight.
     * @returns {boolean}
     */
    has_attachments() {
        const ret = wasm.composer_has_attachments(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {string} key
     * @returns {boolean}
     */
    has_draft(key) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.composer_has_draft(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * Opens the "Keys and commands" dialog from the same rows the page showed.
     */
    help() {
        const ret = wasm.composer_help(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    hide_popup() {
        wasm.composer_hide_popup(this.__wbg_ptr);
    }
    /**
     * Input writes and attachment changes land in the draft of the conversation that is open now.
     */
    keep_draft() {
        const ret = wasm.composer_keep_draft(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Binds the markup already in the document. `transport` is the object described in the module docs.
     * @param {any} transport
     */
    constructor(transport) {
        const ret = wasm.composer_new(transport);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        ComposerFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @returns {number}
     */
    pending_attachments() {
        const ret = wasm.composer_pending_attachments(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The number of items the suggestion popup is showing.
     * @returns {number}
     */
    popup_items() {
        const ret = wasm.composer_popup_items(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Puts text and images back into the input, as a rewind or a failed send does.
     * @param {string} text
     * @param {any} images
     */
    restore(text, images) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.composer_restore(this.__wbg_ptr, ptr0, len0, images);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Runs a local command by its name, for the quick switcher; returns whether it was one.
     * @param {string} text
     * @returns {boolean}
     */
    run_command(text) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.composer_run_command(this.__wbg_ptr, ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return ret[0] !== 0;
    }
    /**
     * Routes one composer line: a message is left to `send()`, a shell line and a slash word are taken here.
     * @returns {boolean}
     */
    run_line() {
        const ret = wasm.composer_run_line(this.__wbg_ptr);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return ret[0] !== 0;
    }
    save_drafts() {
        wasm.composer_save_drafts(this.__wbg_ptr);
    }
    /**
     * Sends the input as the page does: `steer` now, or `queue` for its own turn after this one.
     * @param {string} mode
     * @returns {Promise<void>}
     */
    send(mode) {
        const ptr0 = passStringToWasm0(mode, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.composer_send(this.__wbg_ptr, ptr0, len0);
        return ret;
    }
    /**
     * @returns {string | undefined}
     */
    session() {
        const ret = wasm.composer_session(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * Puts text into the input through the editing command, so Undo takes it back.
     * @param {string} text
     * @param {number | null} [caret]
     */
    set_input(text, caret) {
        const val2 = +(isLikeNone(caret) ? Number.MAX_SAFE_INTEGER : (caret) >>> 0);
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.composer_set_input(this.__wbg_ptr, ptr0, len0, val2);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string[]} sent
     */
    set_sent(sent) {
        const ptr0 = passArrayJsValueToWasm0(sent, wasm.__wbindgen_malloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.composer_set_sent(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * The conversation whose draft the composer shows; switching keeps each conversation's text and attachments.
     * @param {string | null} [session]
     * @param {string | null} [cwd]
     */
    set_session(session, cwd) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = isLikeNone(session) ? 0 : passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = isLikeNone(cwd) ? 0 : passStringToWasm0(cwd, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.composer_set_session(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * The page's conversation state; `null` is a page before a session, and clears the queue cards.
     * @param {any} state
     */
    set_state(state) {
        const ret = wasm.composer_set_state(this.__wbg_ptr, state);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Asks the running turn to stop; the composer shows "Stopping…" until the state says otherwise.
     * @returns {Promise<void>}
     */
    stop() {
        const ret = wasm.composer_stop(this.__wbg_ptr);
        return ret;
    }
    /**
     * @returns {string}
     */
    value() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.composer_value(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
}
if (Symbol.dispose) Composer.prototype[Symbol.dispose] = Composer.prototype.free;

/**
 * One conversation's Files panel state.
 */
export class FilesPanel {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        FilesPanelFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_filespanel_free(ptr, 0);
    }
    /**
     * @returns {string}
     */
    base() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_base(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * The breadcrumb steps; `top` is the localized label for the tree root.
     * @param {string} top
     * @returns {string}
     */
    crumbs_json(top) {
        let deferred3_0;
        let deferred3_1;
        try {
            const ptr0 = passStringToWasm0(top, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.filespanel_crumbs_json(this.__wbg_ptr, ptr0, len0);
            var ptr2 = ret[0];
            var len2 = ret[1];
            if (ret[3]) {
                ptr2 = 0; len2 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred3_0 = ptr2;
            deferred3_1 = len2;
            return getStringFromWasm0(ptr2, len2);
        } finally {
            wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
        }
    }
    /**
     * @param {boolean} chinese
     * @returns {string}
     */
    empty_message(chinese) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_empty_message(this.__wbg_ptr, chinese);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {string}
     */
    folder() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_folder(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Take `GET /api/workbench/files` and keep its rows for filtering.
     * @param {string} listing_json
     */
    load(listing_json) {
        const ptr0 = passStringToWasm0(listing_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.filespanel_load(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Bind the drawer body once; every later load is drawn by [`Self::render`].
     * @param {Element} host
     * @param {boolean} chinese
     * @param {any} transport
     */
    mount(host, chinese, transport) {
        const ret = wasm.filespanel_mount(this.__wbg_ptr, host, chinese, transport);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} root
     */
    constructor(root) {
        const ptr0 = passStringToWasm0(root, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.filespanel_new(ptr0, len0);
        this.__wbg_ptr = ret;
        FilesPanelFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @returns {string}
     */
    order() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_order(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Draw the breadcrumb, filter and tree from the current listing and choices.
     */
    render() {
        const ret = wasm.filespanel_render(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {string}
     */
    root() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_root(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * The session's changed relative paths; the full path is built from the listing root.
     * @param {string} paths_json
     */
    set_changed(paths_json) {
        const ptr0 = passStringToWasm0(paths_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.filespanel_set_changed(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} order
     */
    set_order(order) {
        const ptr0 = passStringToWasm0(order, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.filespanel_set_order(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string} query
     */
    set_query(query) {
        const ptr0 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.filespanel_set_query(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string} root
     */
    set_root(root) {
        const ptr0 = passStringToWasm0(root, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.filespanel_set_root(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string} show
     */
    set_show(show) {
        const ptr0 = passStringToWasm0(show, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.filespanel_set_show(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @returns {string}
     */
    show() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.filespanel_show(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * The rows the list draws, in display order.
     * @returns {string}
     */
    visible_json() {
        let deferred2_0;
        let deferred2_1;
        try {
            const ret = wasm.filespanel_visible_json(this.__wbg_ptr);
            var ptr1 = ret[0];
            var len1 = ret[1];
            if (ret[3]) {
                ptr1 = 0; len1 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred2_0 = ptr1;
            deferred2_1 = len1;
            return getStringFromWasm0(ptr1, len1);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
}
if (Symbol.dispose) FilesPanel.prototype[Symbol.dispose] = FilesPanel.prototype.free;

/**
 * A settled save.
 */
export class FinishStep {
    static __wrap(ptr) {
        const obj = Object.create(FinishStep.prototype);
        obj.__wbg_ptr = ptr;
        FinishStepFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        FinishStepFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_finishstep_free(ptr, 0);
    }
    /**
     * On success, the changes JSON to confirm to the desktop recovery backup.
     * @returns {string | undefined}
     */
    ack() {
        const ret = wasm.finishstep_ack(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * Whether no sync warning remains.
     * @returns {boolean}
     */
    ok() {
        const ret = wasm.finishstep_ok(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Whether this was the newest request and may update the warning.
     * @returns {boolean}
     */
    reported() {
        const ret = wasm.finishstep_reported(this.__wbg_ptr);
        return ret !== 0;
    }
}
if (Symbol.dispose) FinishStep.prototype[Symbol.dispose] = FinishStep.prototype.free;

/**
 * What `SavedState.flush_start()` wants the page to do.
 * @enum {0 | 1 | 2}
 */
export const FlushKind = Object.freeze({
    Wait: 0, "0": "Wait",
    Idle: 1, "1": "Idle",
    Send: 2, "2": "Send",
});

/**
 * One flush step: a request body, or the reason there is nothing to send.
 */
export class FlushStep {
    static __wrap(ptr) {
        const obj = Object.create(FlushStep.prototype);
        obj.__wbg_ptr = ptr;
        FlushStepFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        FlushStepFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_flushstep_free(ptr, 0);
    }
    /**
     * For `Send`: the JSON body for `POST /api/workbench/state`.
     * @returns {string | undefined}
     */
    body() {
        const ret = wasm.flushstep_body(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * For `Send`: whether the fetch must set `keepalive`.
     * @returns {boolean}
     */
    keepalive() {
        const ret = wasm.flushstep_keepalive(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @returns {FlushKind}
     */
    kind() {
        const ret = wasm.flushstep_kind(this.__wbg_ptr);
        return ret;
    }
    /**
     * For `Idle`: whether no sync warning remains.
     * @returns {boolean}
     */
    ok() {
        const ret = wasm.flushstep_ok(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * For `Send`: the request sequence number to pass back to `finish`.
     * @returns {number}
     */
    seq() {
        const ret = wasm.flushstep_seq(this.__wbg_ptr);
        return ret >>> 0;
    }
}
if (Symbol.dispose) FlushStep.prototype[Symbol.dispose] = FlushStep.prototype.free;

/**
 * The Git panel's repository body: tabs, status rows, selection and the actions' platform calls.
 */
export class GitPanel {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        GitPanelFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_gitpanel_free(ptr, 0);
    }
    /**
     * @param {Element} host
     * @param {boolean} chinese
     * @param {any} transport
     */
    mount(host, chinese, transport) {
        const ret = wasm.gitpanel_mount(this.__wbg_ptr, host, chinese, transport);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} data_json
     */
    constructor(data_json) {
        const ptr0 = passStringToWasm0(data_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.gitpanel_new(ptr0, len0);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        GitPanelFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    render() {
        const ret = wasm.gitpanel_render(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} path
     * @param {boolean} chosen
     */
    select(path, chosen) {
        const val2 = +chosen;
        const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.gitpanel_select(this.__wbg_ptr, ptr0, len0, val2);
    }
    /**
     * @returns {string}
     */
    selected_json() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.gitpanel_selected_json(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {string} data_json
     */
    set_data(data_json) {
        const ptr0 = passStringToWasm0(data_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.gitpanel_set_data(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {number} index
     */
    set_tab(index) {
        const ret = wasm.gitpanel_set_tab(this.__wbg_ptr, index);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Draw one commit's patch in the History detail.
     * @param {string} patch
     * @param {boolean} cut
     */
    show_commit_patch(patch, cut) {
        const val2 = +cut;
        const ptr0 = passStringToWasm0(patch, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.gitpanel_show_commit_patch(this.__wbg_ptr, ptr0, len0, val2);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Draw the selected file's patch in the reserved detail area.
     * @param {string} path
     * @param {string} patch
     * @param {boolean} cut
     * @param {boolean} staged
     */
    show_patch(path, patch, cut, staged) {
        const val3 = +cut;
        const val4 = +staged;
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(patch, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.gitpanel_show_patch(this.__wbg_ptr, ptr0, len0, ptr1, len1, val3, val4);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
}
if (Symbol.dispose) GitPanel.prototype[Symbol.dispose] = GitPanel.prototype.free;

/**
 * The page's handle to the model chip and picker. Constructed once, after the page's state exists.
 */
export class ModelControls {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        ModelControlsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_modelcontrols_free(ptr, 0);
    }
    /**
     * @param {string} picked
     * @returns {any}
     */
    chooseModel(picked) {
        const ptr0 = passStringToWasm0(picked, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.modelcontrols_chooseModel(this.__wbg_ptr, ptr0, len0);
        return ret;
    }
    /**
     * @param {string} key
     * @param {any} value
     */
    chooseNext(key, value) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.modelcontrols_chooseNext(this.__wbg_ptr, ptr0, len0, value);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {string}
     */
    context() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.modelcontrols_context(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    draw() {
        const ret = wasm.modelcontrols_draw(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {string | undefined}
     */
    effortNow() {
        const ret = wasm.modelcontrols_effortNow(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * @param {string} id
     * @returns {string}
     */
    label(id) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.modelcontrols_label(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * A brand mark, or null while its name is being looked up; `redraw` runs once it is known.
     * @param {string} name
     * @param {Function | null} [redraw]
     * @returns {any}
     */
    logo(name, redraw) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.modelcontrols_logo(this.__wbg_ptr, ptr0, len0, isLikeNone(redraw) ? 0 : addToExternrefTable0(redraw));
        return ret;
    }
    /**
     * The Rust row model as the page's `modelMeta`: one row, or an empty object.
     * @param {string} id
     * @returns {any}
     */
    meta(id) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.modelcontrols_meta(this.__wbg_ptr, ptr0, len0);
        return ret;
    }
    /**
     * @returns {string | undefined}
     */
    modelNow() {
        const ret = wasm.modelcontrols_modelNow(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * A model's name with its mark before it.
     * @param {string} name
     * @param {string} text
     * @returns {Element}
     */
    name(name, text) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.modelcontrols_name(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * @param {any} bindings
     */
    constructor(bindings) {
        const ret = wasm.modelcontrols_new(bindings);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        ModelControlsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @returns {any}
     */
    next() {
        const ret = wasm.modelcontrols_next(this.__wbg_ptr);
        return ret;
    }
    /**
     * @param {Element} anchor
     * @returns {any}
     */
    pickEffort(anchor) {
        const ret = wasm.modelcontrols_pickEffort(this.__wbg_ptr, anchor);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    pick() {
        const ret = wasm.modelcontrols_pick(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {any}
     */
    prefetch() {
        const ret = wasm.modelcontrols_prefetch(this.__wbg_ptr);
        return ret;
    }
    /**
     * @param {string} effort
     * @returns {any}
     */
    setEffort(effort) {
        const ptr0 = passStringToWasm0(effort, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.modelcontrols_setEffort(this.__wbg_ptr, ptr0, len0);
        return ret;
    }
    /**
     * @param {string} id
     * @returns {string}
     */
    source(id) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.modelcontrols_source(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * @returns {boolean}
     */
    sync() {
        const ret = wasm.modelcontrols_sync(this.__wbg_ptr);
        return ret !== 0;
    }
}
if (Symbol.dispose) ModelControls.prototype[Symbol.dispose] = ModelControls.prototype.free;

/**
 * Where opening a workbench page sent the page.
 * @enum {0 | 1 | 2 | 3}
 */
export const OpenKind = Object.freeze({
    Ignored: 0, "0": "Ignored",
    Drawer: 1, "1": "Drawer",
    Terminal: 2, "2": "Terminal",
    Settings: 3, "3": "Settings",
});

/**
 * The result of `WorkbenchNav.open()`: the kind, plus the Settings page when there is one.
 */
export class Opened {
    static __wrap(ptr) {
        const obj = Object.create(Opened.prototype);
        obj.__wbg_ptr = ptr;
        OpenedFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        OpenedFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_opened_free(ptr, 0);
    }
    /**
     * @returns {OpenKind}
     */
    kind() {
        const ret = wasm.opened_kind(this.__wbg_ptr);
        return ret;
    }
    /**
     * @returns {string | undefined}
     */
    settings_page() {
        const ret = wasm.opened_settings_page(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
}
if (Symbol.dispose) Opened.prototype[Symbol.dispose] = Opened.prototype.free;

/**
 * The page's command adapter: the quick switcher, find, and the shortcuts around them.
 */
export class PageCommands {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PageCommandsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_pagecommands_free(ptr, 0);
    }
    closeFind() {
        const ret = wasm.pagecommands_closeFind(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * `bridge` is the page's `commandsHost`: its view, command table, and the services it lends.
     * @param {any} bridge
     */
    constructor(bridge) {
        const ret = wasm.pagecommands_new(bridge);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        PageCommandsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    openFind() {
        const ret = wasm.pagecommands_openFind(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    openPalette() {
        const ret = wasm.pagecommands_openPalette(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
}
if (Symbol.dispose) PageCommands.prototype[Symbol.dispose] = PageCommands.prototype.free;

/**
 * The page's `showEvent`: server events in, the transcript, composer and controls out.
 */
export class PageEvents {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PageEventsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_pageevents_free(ptr, 0);
    }
    /**
     * The Rust composer instance the page's other renderers still call.
     * @returns {any}
     */
    composer() {
        const ret = wasm.pageevents_composer(this.__wbg_ptr);
        return ret;
    }
    /**
     * @param {any} history
     */
    hydrateHistory(history) {
        const ret = wasm.pageevents_hydrateHistory(this.__wbg_ptr, history);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * `bridge` is the page's `freehandPage`: its view object, command table and its callbacks.
     * @param {Element} log
     * @param {any} bridge
     */
    constructor(log, bridge) {
        const ret = wasm.pageevents_new(log, bridge);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        PageEventsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Applies one server event exactly as the page's `showEvent` did.
     * @param {any} event
     */
    show(event) {
        const ret = wasm.pageevents_show(this.__wbg_ptr, event);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * The Rust transcript instance the page's other renderers still call.
     * @returns {any}
     */
    transcript() {
        const ret = wasm.pageevents_transcript(this.__wbg_ptr);
        return ret;
    }
}
if (Symbol.dispose) PageEvents.prototype[Symbol.dispose] = PageEvents.prototype.free;

/**
 * The page's presentation controller, bound to its state, its conversation and its other controls.
 */
export class PagePresentation {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PagePresentationFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_pagepresentation_free(ptr, 0);
    }
    /**
     * @param {string} text
     */
    announce(text) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.pagepresentation_announce(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} theme
     */
    apply_theme(theme) {
        const ret = wasm.pagepresentation_apply_theme(this.__wbg_ptr, theme);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} event
     */
    code_action(event) {
        const ret = wasm.pagepresentation_code_action(this.__wbg_ptr, event);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} text
     * @param {string} said
     * @param {any} button
     * @returns {Promise<any>}
     */
    copy(text, said, button) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(said, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.pagepresentation_copy(this.__wbg_ptr, ptr0, len0, ptr1, len1, button);
        return ret;
    }
    /**
     * @param {any} history
     * @param {boolean} busy
     */
    draw_history(history, busy) {
        const ret = wasm.pagepresentation_draw_history(this.__wbg_ptr, history, busy);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    draw_title() {
        const ret = wasm.pagepresentation_draw_title(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} id
     * @param {any} title
     * @param {any} body
     */
    ended(id, title, body) {
        const ret = wasm.pagepresentation_ended(this.__wbg_ptr, id, title, body);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} error
     * @param {boolean} show
     */
    failed(error, show) {
        const ret = wasm.pagepresentation_failed(this.__wbg_ptr, error, show);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    follow_scroll() {
        const ret = wasm.pagepresentation_follow_scroll(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    init_panel_resize() {
        const ret = wasm.pagepresentation_init_panel_resize(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    latest() {
        const ret = wasm.pagepresentation_latest(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    leave_bottom() {
        const ret = wasm.pagepresentation_leave_bottom(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    more_menu() {
        const ret = wasm.pagepresentation_more_menu(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {boolean}
     */
    near_bottom() {
        const ret = wasm.pagepresentation_near_bottom(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {any} view
     * @param {any} desktop
     * @param {Element} log
     * @param {any} hooks
     */
    constructor(view, desktop, log, hooks) {
        const ret = wasm.pagepresentation_new(view, desktop, log, hooks);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        PagePresentationFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {string} text
     * @param {boolean} copy_diag
     */
    notice(text, copy_diag) {
        const val2 = +copy_diag;
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.pagepresentation_notice(this.__wbg_ptr, ptr0, len0, val2);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {any}
     */
    reading_position() {
        const ret = wasm.pagepresentation_reading_position(this.__wbg_ptr);
        return ret;
    }
    /**
     * @param {string} where_
     * @param {any} detail
     */
    record_diag(where_, detail) {
        const ptr0 = passStringToWasm0(where_, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.pagepresentation_record_diag(this.__wbg_ptr, ptr0, len0, detail);
    }
    /**
     * @param {Element} node
     * @param {string} text
     */
    render_markdown(node, text) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.pagepresentation_render_markdown(this.__wbg_ptr, node, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} position
     */
    restore_reading(position) {
        wasm.pagepresentation_restore_reading(this.__wbg_ptr, position);
    }
    /**
     * @param {any} state
     */
    set_state(state) {
        const ret = wasm.pagepresentation_set_state(this.__wbg_ptr, state);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {boolean} on
     */
    set_stopping(on) {
        const ret = wasm.pagepresentation_set_stopping(this.__wbg_ptr, on);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {boolean} on
     */
    set_working(on) {
        const ret = wasm.pagepresentation_set_working(this.__wbg_ptr, on);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} event
     */
    show(event) {
        const ret = wasm.pagepresentation_show(this.__wbg_ptr, event);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {any} state
     */
    sync_composer_state(state) {
        const ret = wasm.pagepresentation_sync_composer_state(this.__wbg_ptr, state);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    sync_latest() {
        const ret = wasm.pagepresentation_sync_latest(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    to_bottom() {
        const ret = wasm.pagepresentation_to_bottom(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} text
     * @param {any} action
     * @param {any} mark
     * @returns {Element}
     */
    toast(text, action, mark) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.pagepresentation_toast(this.__wbg_ptr, ptr0, len0, action, mark);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * @param {boolean} still
     * @returns {Element}
     */
    welcome(still) {
        const ret = wasm.pagepresentation_welcome(this.__wbg_ptr, still);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
}
if (Symbol.dispose) PagePresentation.prototype[Symbol.dispose] = PagePresentation.prototype.free;

/**
 * The rail's pointer and keyboard glue: the Rust timeline decides the layout, marks and preview.
 */
export class PageTimeline {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PageTimelineFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_pagetimeline_free(ptr, 0);
    }
    /**
     * @param {Element} log
     * @param {Function} before_jump
     */
    constructor(log, before_jump) {
        const ret = wasm.pagetimeline_new(log, before_jump);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        PageTimelineFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
}
if (Symbol.dispose) PageTimeline.prototype[Symbol.dispose] = PageTimeline.prototype.free;

/**
 * The page's handle to the project panels. Constructed once, after the packaged module is ready.
 */
export class Panels {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PanelsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_panels_free(ptr, 0);
    }
    /**
     * `window.freehandPanels.drawTabs(kind)` from the drawer's owner.
     * @param {string | null} [kind]
     */
    drawTabs(kind) {
        var ptr0 = isLikeNone(kind) ? 0 : passStringToWasm0(kind, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.panels_drawTabs(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {any} bindings
     */
    constructor(bindings) {
        const ret = wasm.panels_new(bindings);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        PanelsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {string} key
     */
    openPanel(key) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.panels_openPanel(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * Refreshes the Git summary and project scripts for the current place.
     */
    refresh() {
        wasm.panels_refresh(this.__wbg_ptr);
    }
    /**
     * The current Git summary, or `null` when there is none.
     * @returns {any}
     */
    summary() {
        const ret = wasm.panels_summary(this.__wbg_ptr);
        return ret;
    }
    terminalHide() {
        wasm.panels_terminalHide(this.__wbg_ptr);
    }
    terminalSessionChanged() {
        wasm.panels_terminalSessionChanged(this.__wbg_ptr);
    }
    terminalShow() {
        wasm.panels_terminalShow(this.__wbg_ptr);
    }
    /**
     * Starts a terminal, or the project script named by `command`.
     * @param {string | null} [command]
     * @param {string | null} [name]
     */
    terminalStart(command, name) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = isLikeNone(command) ? 0 : passStringToWasm0(command, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = isLikeNone(name) ? 0 : passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        wasm.panels_terminalStart(this.__wbg_ptr, ptr0, len0, ptr1, len1);
    }
    terminalToggle() {
        wasm.panels_terminalToggle(this.__wbg_ptr);
    }
    togglePanel() {
        wasm.panels_togglePanel(this.__wbg_ptr);
    }
}
if (Symbol.dispose) Panels.prototype[Symbol.dispose] = Panels.prototype.free;

/**
 * The page's `PEN` object: `length` is a number and `at(k)` is path data.
 */
export class PenHandle {
    static __wrap(ptr) {
        const obj = Object.create(PenHandle.prototype);
        obj.__wbg_ptr = ptr;
        PenHandleFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        PenHandleFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_penhandle_free(ptr, 0);
    }
    /**
     * @param {number} k
     * @returns {string}
     */
    at(k) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.penhandle_at(this.__wbg_ptr, k);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {number}
     */
    get length() {
        const ret = wasm.penhandle_length(this.__wbg_ptr);
        return ret;
    }
}
if (Symbol.dispose) PenHandle.prototype[Symbol.dispose] = PenHandle.prototype.free;

export class Projects {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        ProjectsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_projects_free(ptr, 0);
    }
    /**
     * @param {any} folder
     * @returns {Promise<any>}
     */
    addProject(folder) {
        const ret = wasm.projects_addProject(this.__wbg_ptr, folder);
        return ret;
    }
    drawSessions() {
        wasm.projects_drawSessions(this.__wbg_ptr);
    }
    drawSideButtons() {
        wasm.projects_drawSideButtons(this.__wbg_ptr);
    }
    /**
     * @param {string} id
     * @param {string} name
     * @param {boolean} on
     * @param {boolean | null} [undone]
     */
    flagSession(id, name, on, undone) {
        const val3 = +on;
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        wasm.projects_flagSession(this.__wbg_ptr, ptr0, len0, ptr1, len1, val3, isLikeNone(undone) ? 0xFFFFFF : undone ? 1 : 0);
    }
    /**
     * @param {any} cwd
     * @returns {Promise<any>}
     */
    loadCommands(cwd) {
        const ret = wasm.projects_loadCommands(this.__wbg_ptr, cwd);
        return ret;
    }
    /**
     * @param {any} cwd
     * @param {Function | null} [current]
     * @returns {Promise<any>}
     */
    loadOverview(cwd, current) {
        const ret = wasm.projects_loadOverview(this.__wbg_ptr, cwd, isLikeNone(current) ? 0 : addToExternrefTable0(current));
        return ret;
    }
    /**
     * @param {string} id
     * @param {number | null} [at]
     */
    markSeen(id, at) {
        const val2 = +(isLikeNone(at) ? 0 : at);
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.projects_markSeen(this.__wbg_ptr, ptr0, len0, !isLikeNone(at), val2);
    }
    newConversation() {
        wasm.projects_newConversation(this.__wbg_ptr);
    }
    /**
     * @param {any} bindings
     */
    constructor(bindings) {
        const ret = wasm.projects_new(bindings);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        ProjectsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {any} folder
     */
    openFolder(folder) {
        wasm.projects_openFolder(this.__wbg_ptr, folder);
    }
    /**
     * @param {Element} anchor
     * @returns {any}
     */
    pickProject(anchor) {
        const ret = wasm.projects_pickProject(this.__wbg_ptr, anchor);
        return ret;
    }
    /**
     * @param {string} id
     * @param {any} title
     */
    renameSession(id, title) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.projects_renameSession(this.__wbg_ptr, ptr0, len0, title);
    }
    /**
     * @param {boolean} on
     */
    search(on) {
        wasm.projects_search(this.__wbg_ptr, on);
    }
    /**
     * @param {any} data
     * @returns {Array<any>}
     */
    sessionGroups(data) {
        const ret = wasm.projects_sessionGroups(this.__wbg_ptr, data);
        return ret;
    }
    /**
     * @param {string} id
     * @param {string} title
     * @param {any} flags
     * @param {Element | null | undefined} anchor
     * @param {any} extra
     * @returns {Array<any>}
     */
    sessionMenu(id, title, flags, anchor, extra) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.projects_sessionMenu(this.__wbg_ptr, ptr0, len0, ptr1, len1, flags, isLikeNone(anchor) ? 0 : addToExternrefTable0(anchor), extra);
        return ret;
    }
    /**
     * @param {any} project
     */
    showArchived(project) {
        wasm.projects_showArchived(this.__wbg_ptr, project);
    }
    /**
     * @returns {boolean}
     */
    sideOver() {
        const ret = wasm.projects_sideOver(this.__wbg_ptr);
        return ret !== 0;
    }
    toggleSide() {
        wasm.projects_toggleSide(this.__wbg_ptr);
    }
    /**
     * @param {string} id
     * @param {number | null} [at]
     */
    unmarkSeen(id, at) {
        const val2 = +(isLikeNone(at) ? 0 : at);
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.projects_unmarkSeen(this.__wbg_ptr, ptr0, len0, !isLikeNone(at), val2);
    }
}
if (Symbol.dispose) Projects.prototype[Symbol.dispose] = Projects.prototype.free;

/**
 * The page's mirrored localStorage values and save queue.
 *
 * Construct it after `window.freehandSavedState` exists. The caller writes saved values only through
 * this object, drives the debounce from the `bool` returned by `set`/`remove`, sends `FlushStep`
 * bodies with fetch, and calls `finish` with `timed_out` when the 15-second abort fires.
 */
export class SavedState {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SavedStateFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_savedstate_free(ptr, 0);
    }
    /**
     * The desktop recovery backup could not be saved.
     */
    backup_failed() {
        wasm.savedstate_backup_failed(this.__wbg_ptr);
    }
    /**
     * The changes of a request that has not settled, for the desktop acknowledgement.
     * @param {number} seq
     * @returns {string | undefined}
     */
    changes_json(seq) {
        const ret = wasm.savedstate_changes_json(this.__wbg_ptr, seq);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * @returns {string}
     */
    error() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.savedstate_error(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Settle a send. `timed_out` distinguishes the 15-second abort from a fetch error.
     * @param {number} seq
     * @param {boolean} ok
     * @param {string | null | undefined} error
     * @param {boolean} timed_out
     * @returns {FinishStep}
     */
    finish(seq, ok, error, timed_out) {
        const val2 = +seq;
        const val3 = +ok;
        const val4 = +timed_out;
        var ptr0 = isLikeNone(error) ? 0 : passStringToWasm0(error, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.savedstate_finish(this.__wbg_ptr, val2, val3, ptr0, len0, val4);
        return FinishStep.__wrap(ret);
    }
    /**
     * @param {boolean} leaving
     * @returns {FlushStep}
     */
    flush_start(leaving) {
        const ret = wasm.savedstate_flush_start(this.__wbg_ptr, leaving);
        return FlushStep.__wrap(ret);
    }
    /**
     * A mirrored key's value, falling back to native storage for unmirrored keys.
     * @param {string} key
     * @returns {string | undefined}
     */
    get(key) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.savedstate_get(this.__wbg_ptr, ptr0, len0);
        let v2;
        if (ret[0] !== 0) {
            v2 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v2;
    }
    /**
     * @returns {boolean}
     */
    has_pending() {
        const ret = wasm.savedstate_has_pending(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {any} saved
     */
    constructor(saved) {
        const ret = wasm.savedstate_new(saved);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        SavedStateFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Mirror `localStorage.removeItem`. Returns whether the debounce should restart.
     * @param {string} key
     * @returns {boolean}
     */
    remove(key) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.savedstate_remove(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * Mirror `localStorage.setItem`. Returns whether the debounce should restart.
     * @param {string} key
     * @param {string} value
     * @returns {boolean}
     */
    set(key, value) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(value, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.savedstate_set(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        return ret !== 0;
    }
    /**
     * A `storage` event from another tab.
     * @param {string} key
     * @param {string | null} [value]
     */
    storage_changed(key, value) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = isLikeNone(value) ? 0 : passStringToWasm0(value, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        wasm.savedstate_storage_changed(this.__wbg_ptr, ptr0, len0, ptr1, len1);
    }
    /**
     * The next `{key: value}` to hand to the desktop recovery backup, as JSON.
     * @returns {string | undefined}
     */
    take_backup_json() {
        const ret = wasm.savedstate_take_backup_json(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
}
if (Symbol.dispose) SavedState.prototype[Symbol.dispose] = SavedState.prototype.free;

export class SessionController {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SessionControllerFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_sessioncontroller_free(ptr, 0);
    }
    /**
     * @param {boolean} loading
     */
    clear_session(loading) {
        const ret = wasm.sessioncontroller_clear_session(this.__wbg_ptr, loading);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {Promise<boolean>}
     */
    ensure_session() {
        const ret = wasm.sessioncontroller_ensure_session(this.__wbg_ptr);
        return ret;
    }
    /**
     * The page's `sessionFlow.forkStep`, the one decision left outside this section.
     * @param {boolean} busy
     * @returns {string}
     */
    forkStep(busy) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.sessioncontroller_forkStep(this.__wbg_ptr, busy);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    keep_draft() {
        const ret = wasm.sessioncontroller_keep_draft(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * The page's `sessionLoad`: the counter every later consumer still reads as a value.
     * @returns {number}
     */
    load() {
        const ret = wasm.sessioncontroller_load(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * @returns {string}
     */
    location_body() {
        let deferred2_0;
        let deferred2_1;
        try {
            const ret = wasm.sessioncontroller_location_body(this.__wbg_ptr);
            var ptr1 = ret[0];
            var len1 = ret[1];
            if (ret[3]) {
                ptr1 = 0; len1 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred2_0 = ptr1;
            deferred2_1 = len1;
            return getStringFromWasm0(ptr1, len1);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * @param {any} view
     * @param {any} hooks
     */
    constructor(view, hooks) {
        const ret = wasm.sessioncontroller_new(view, hooks);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        SessionControllerFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Opens `id`; `carry` keeps what is typed in the input for the session being made.
     * @param {string} id
     * @param {boolean} carry
     * @returns {Promise<boolean>}
     */
    open_session(id, carry) {
        const val2 = +carry;
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sessioncontroller_open_session(this.__wbg_ptr, ptr0, len0, val2);
        return ret;
    }
    /**
     * @param {string} text
     */
    put_in_input(text) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sessioncontroller_put_in_input(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    save_drafts() {
        const ret = wasm.sessioncontroller_save_drafts(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} path
     * @returns {string}
     */
    with_cwd(path) {
        let deferred3_0;
        let deferred3_1;
        try {
            const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.sessioncontroller_with_cwd(this.__wbg_ptr, ptr0, len0);
            var ptr2 = ret[0];
            var len2 = ret[1];
            if (ret[3]) {
                ptr2 = 0; len2 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred3_0 = ptr2;
            deferred3_1 = len2;
            return getStringFromWasm0(ptr2, len2);
        } finally {
            wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
        }
    }
}
if (Symbol.dispose) SessionController.prototype[Symbol.dispose] = SessionController.prototype.free;

export class SessionStream {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SessionStreamFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_sessionstream_free(ptr, 0);
    }
    constructor() {
        const ret = wasm.sessionstream_new();
        this.__wbg_ptr = ret;
        SessionStreamFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {string} id
     * @param {Function} current
     * @param {Function} show
     * @param {Function} notice
     * @param {Function} reopen
     * @returns {Promise<any>}
     */
    start(id, current, show, notice, reopen) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sessionstream_start(this.__wbg_ptr, ptr0, len0, current, show, notice, reopen);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    stop() {
        wasm.sessionstream_stop(this.__wbg_ptr);
    }
}
if (Symbol.dispose) SessionStream.prototype[Symbol.dispose] = SessionStream.prototype.free;

export class Sidebar {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SidebarFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_sidebar_free(ptr, 0);
    }
    /**
     * @param {string} overview_json
     * @returns {string}
     */
    finished(overview_json) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(overview_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.sidebar_finished(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * @returns {string}
     */
    folds_json() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.sidebar_folds_json(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {string | null} [path]
     * @returns {boolean}
     */
    is_unfolded(path) {
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_is_unfolded(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string | null | undefined} path
     * @param {number} total
     * @param {number} current
     * @param {number} limit
     * @returns {number}
     */
    list_count(path, total, current, limit) {
        const val2 = +total;
        const val3 = +current;
        const val4 = +limit;
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_list_count(this.__wbg_ptr, ptr0, len0, val2, val3, val4);
        return ret >>> 0;
    }
    /**
     * @param {string} overview_json
     * @returns {boolean}
     */
    load(overview_json) {
        const ptr0 = passStringToWasm0(overview_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_load(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string} id
     * @param {number} at
     * @returns {string}
     */
    mark_seen(id, at) {
        let deferred3_0;
        let deferred3_1;
        try {
            const val2 = +at;
            const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.sidebar_mark_seen(this.__wbg_ptr, ptr0, len0, val2);
            deferred3_0 = ret[0];
            deferred3_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
        }
    }
    /**
     * @param {string} seen_json
     */
    constructor(seen_json) {
        const ptr0 = passStringToWasm0(seen_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_new(ptr0, len0);
        this.__wbg_ptr = ret;
        SidebarFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {number} current
     * @param {number} total
     * @param {number} by
     * @returns {number}
     */
    next_focus(current, total, by) {
        const ret = wasm.sidebar_next_focus(this.__wbg_ptr, current, total, by);
        return ret;
    }
    /**
     * @param {string} sessions_json
     * @param {string} drafted_json
     * @returns {string}
     */
    order(sessions_json, drafted_json) {
        let deferred3_0;
        let deferred3_1;
        try {
            let ptr0, len0, ptr1, len1;
            try {
                ptr0 = passStringToWasm0(sessions_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
                len0 = WASM_VECTOR_LEN;
                ptr1 = passStringToWasm0(drafted_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
                len1 = WASM_VECTOR_LEN;
            } catch (e) {
                if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
                if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
                throw e;
            }
            const ret = wasm.sidebar_order(this.__wbg_ptr, ptr0, len0, ptr1, len1);
            deferred3_0 = ret[0];
            deferred3_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
        }
    }
    /**
     * @param {string | null} [path]
     * @returns {boolean}
     */
    project_open(path) {
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_project_open(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string} id
     * @returns {boolean}
     */
    section_folded(id) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_section_folded(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string} query
     * @param {number} pinned
     * @param {boolean} loose
     * @returns {string}
     */
    section_visibility(query, pinned, loose) {
        let deferred4_0;
        let deferred4_1;
        try {
            const val2 = +pinned;
            const val3 = +loose;
            const ptr0 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.sidebar_section_visibility(this.__wbg_ptr, ptr0, len0, val2, val3);
            deferred4_0 = ret[0];
            deferred4_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
        }
    }
    /**
     * @param {string} folded_json
     * @param {string} unfolded_json
     * @param {string} sections_json
     */
    set_folds(folded_json, unfolded_json, sections_json) {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
            ptr0 = passStringToWasm0(folded_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(unfolded_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
            ptr2 = passStringToWasm0(sections_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len2 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        wasm.sidebar_set_folds(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
    }
    /**
     * @param {string} id
     * @param {boolean} folded
     */
    set_section_folded(id, folded) {
        const val2 = +folded;
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.sidebar_set_section_folded(this.__wbg_ptr, ptr0, len0, val2);
    }
    /**
     * @param {string | null | undefined} session
     * @param {boolean} hidden
     */
    set_view(session, hidden) {
        const val2 = +hidden;
        var ptr0 = isLikeNone(session) ? 0 : passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.sidebar_set_view(this.__wbg_ptr, ptr0, len0, val2);
    }
    /**
     * @param {string | null} [path]
     */
    show_fewer(path) {
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.sidebar_show_fewer(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string | null} [path]
     */
    show_more(path) {
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.sidebar_show_more(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string | null} [path]
     * @returns {boolean}
     */
    toggle_project(path) {
        var ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_toggle_project(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string} id
     * @param {number} at
     * @returns {string}
     */
    unmark_seen(id, at) {
        let deferred3_0;
        let deferred3_1;
        try {
            const val2 = +at;
            const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.sidebar_unmark_seen(this.__wbg_ptr, ptr0, len0, val2);
            deferred3_0 = ret[0];
            deferred3_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
        }
    }
    /**
     * @param {string} id
     * @returns {boolean}
     */
    unread(id) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_unread(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {string} id
     * @returns {boolean}
     */
    updated_since_seen(id) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.sidebar_updated_since_seen(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
}
if (Symbol.dispose) Sidebar.prototype[Symbol.dispose] = Sidebar.prototype.free;

/**
 * The skills drawer's list and per-row description.
 */
export class SkillsPanel {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SkillsPanelFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_skillspanel_free(ptr, 0);
    }
    /**
     * The sentence under one skill's name, or its path when it has no description.
     * @param {string} name
     * @returns {string}
     */
    about(name) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.skillspanel_about(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    close_editor() {
        const ret = wasm.skillspanel_close_editor(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string} name
     * @returns {boolean}
     */
    has(name) {
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.skillspanel_has(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * Take `GET /api/workbench/skills`; JSON is `{items: [...]}`.
     * @param {string} list_json
     */
    load(list_json) {
        const ptr0 = passStringToWasm0(list_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.skillspanel_load(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Bind the Skills body and draw list and editor.
     * @param {Element} host
     * @param {boolean} chinese
     * @param {any} transport
     */
    mount(host, chinese, transport) {
        const ret = wasm.skillspanel_mount(this.__wbg_ptr, host, chinese, transport);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {string}
     */
    names_json() {
        let deferred2_0;
        let deferred2_1;
        try {
            const ret = wasm.skillspanel_names_json(this.__wbg_ptr);
            var ptr1 = ret[0];
            var len1 = ret[1];
            if (ret[3]) {
                ptr1 = 0; len1 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred2_0 = ptr1;
            deferred2_1 = len1;
            return getStringFromWasm0(ptr1, len1);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    constructor() {
        const ret = wasm.skillspanel_new();
        this.__wbg_ptr = ret;
        SkillsPanelFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    render() {
        const ret = wasm.skillspanel_render(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Open the editor with an existing or imported skill's words.
     * @param {string} name
     * @param {string} text
     */
    set_editor(name, text) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.skillspanel_set_editor(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
}
if (Symbol.dispose) SkillsPanel.prototype[Symbol.dispose] = SkillsPanel.prototype.free;

/**
 * The page's hint and one suggestion job.
 */
export class Suggestions {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SuggestionsFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_suggestions_free(ptr, 0);
    }
    /**
     * Takes the hint into the input when it still belongs to the open empty draft.
     * @returns {boolean}
     */
    accept() {
        const ret = wasm.suggestions_accept(this.__wbg_ptr);
        return ret !== 0;
    }
    cancel() {
        wasm.suggestions_cancel(this.__wbg_ptr);
    }
    /**
     * A pushed `suggestion` event. Results for another job, turn or page are ignored.
     * @param {any} event
     */
    display(event) {
        wasm.suggestions_display(this.__wbg_ptr, event);
    }
    draftChanged() {
        wasm.suggestions_draftChanged(this.__wbg_ptr);
    }
    editing() {
        wasm.suggestions_editing(this.__wbg_ptr);
    }
    /**
     * Navigation hides the hint but is not dismissal; a finished result stays in the server's cache.
     */
    leave() {
        wasm.suggestions_leave(this.__wbg_ptr);
    }
    /**
     * @param {any} options
     */
    constructor(options) {
        const ret = wasm.suggestions_new(options);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        this.__wbg_ptr = ret[0];
        SuggestionsFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    resume() {
        wasm.suggestions_resume(this.__wbg_ptr);
    }
    /**
     * A state change, from the page event or a caller that knows the conversation moved.
     */
    sync() {
        wasm.suggestions_sync(this.__wbg_ptr);
    }
}
if (Symbol.dispose) Suggestions.prototype[Symbol.dispose] = Suggestions.prototype.free;

export class TerminalPanel {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        TerminalPanelFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_terminalpanel_free(ptr, 0);
    }
    /**
     * Follow the page's conversation without discarding the list or invalidating requests.
     * @param {string} owner
     */
    attach(owner) {
        const ptr0 = passStringToWasm0(owner, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.terminalpanel_attach(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string} id
     * @returns {boolean}
     */
    choose(id) {
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminalpanel_choose(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * Close a tab; returns the current tab's id, or empty when the list is now empty.
     * @param {string} id
     * @returns {string}
     */
    closed(id) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.terminalpanel_closed(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * @returns {string | undefined}
     */
    current_json() {
        const ret = wasm.terminalpanel_current_json(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * The drawer height while dragging, clamped to the page's limits.
     * @param {number} from
     * @param {number} start_y
     * @param {number} current_y
     * @param {number} inner_height
     * @returns {number}
     */
    dragHeight(from, start_y, current_y, inner_height) {
        const ret = wasm.terminalpanel_dragHeight(this.__wbg_ptr, from, start_y, current_y, inner_height);
        return ret >>> 0;
    }
    /**
     * Rows and columns after the page's minimums.
     * @param {number} rows
     * @param {number} cols
     * @returns {string}
     */
    fit(rows, cols) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.terminalpanel_fit(this.__wbg_ptr, rows, cols);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {number}
     */
    height() {
        const ret = wasm.terminalpanel_height(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * @returns {boolean}
     */
    hidden() {
        const ret = wasm.terminalpanel_hidden(this.__wbg_ptr);
        return ret !== 0;
    }
    hide() {
        wasm.terminalpanel_hide(this.__wbg_ptr);
    }
    /**
     * Take `GET /api/workbench/terminals`; JSON is `{items: [...]}`.
     * @param {string} owner
     * @param {string} list_json
     */
    listed(owner, list_json) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(owner, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(list_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.terminalpanel_listed(this.__wbg_ptr, ptr0, len0, ptr1, len1);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {number} revision
     * @param {string} session
     * @returns {boolean}
     */
    live(revision, session) {
        const val2 = +revision;
        const ptr0 = passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminalpanel_live(this.__wbg_ptr, val2, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {number} height
     */
    constructor(height) {
        const ret = wasm.terminalpanel_new(height);
        this.__wbg_ptr = ret;
        TerminalPanelFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @returns {string}
     */
    owner() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.terminalpanel_owner(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * The poll request for the current tab: `{id, after}`, or empty.
     * @returns {string | undefined}
     */
    poll_json() {
        const ret = wasm.terminalpanel_poll_json(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * Draw the terminal tab strip; choosing or closing a tab is forwarded to the page's
     * lifecycle owner, which owns the PTY and screen reset.
     * @param {Element} container
     * @param {boolean} chinese
     * @param {any} transport
     */
    render_tabs(container, chinese, transport) {
        const ret = wasm.terminalpanel_render_tabs(this.__wbg_ptr, container, chinese, transport);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {number}
     */
    revision() {
        const ret = wasm.terminalpanel_revision(this.__wbg_ptr);
        return ret;
    }
    /**
     * A conversation switch: returns whether the visible drawer should load again.
     * @param {string} owner
     * @returns {boolean}
     */
    session_changed(owner) {
        const ptr0 = passStringToWasm0(owner, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminalpanel_session_changed(this.__wbg_ptr, ptr0, len0);
        return ret !== 0;
    }
    /**
     * @param {number} height
     * @param {number} inner_height
     */
    set_height(height, inner_height) {
        wasm.terminalpanel_set_height(this.__wbg_ptr, height, inner_height);
    }
    show() {
        wasm.terminalpanel_show(this.__wbg_ptr);
    }
    /**
     * Add a started terminal, as JSON, and make it current.
     * @param {string} tab_json
     */
    started(tab_json) {
        const ptr0 = passStringToWasm0(tab_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminalpanel_started(this.__wbg_ptr, ptr0, len0);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {string}
     */
    tabs_json() {
        let deferred2_0;
        let deferred2_1;
        try {
            const ret = wasm.terminalpanel_tabs_json(this.__wbg_ptr);
            var ptr1 = ret[0];
            var len1 = ret[1];
            if (ret[3]) {
                ptr1 = 0; len1 = 0;
                throw takeFromExternrefTable0(ret[2]);
            }
            deferred2_0 = ptr1;
            deferred2_1 = len1;
            return getStringFromWasm0(ptr1, len1);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * The visible title for a tab id.
     * @param {string} id
     * @param {boolean} chinese
     * @returns {string | undefined}
     */
    title(id, chinese) {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminalpanel_title(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    toggle() {
        wasm.terminalpanel_toggle(this.__wbg_ptr);
    }
}
if (Symbol.dispose) TerminalPanel.prototype[Symbol.dispose] = TerminalPanel.prototype.free;

/**
 * The page's `new FreehandTerminal.Screen(rows, cols, respond)`.
 */
export class TerminalScreen {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        TerminalScreenFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_terminalscreen_free(ptr, 0);
    }
    /**
     * @returns {boolean}
     */
    get appCursor() {
        const ret = wasm.terminalscreen_appCursor(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @returns {boolean}
     */
    get bracketedPaste() {
        const ret = wasm.terminalscreen_bracketedPaste(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @returns {number}
     */
    get cols() {
        const ret = wasm.terminalscreen_cols(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * @param {number} rows
     * @param {number} cols
     * @param {Function | null} [respond]
     */
    constructor(rows, cols, respond) {
        const val1 = +rows;
        const val2 = +cols;
        const ret = wasm.terminalscreen_new(val1, val2, isLikeNone(respond) ? 0 : addToExternrefTable0(respond));
        this.__wbg_ptr = ret;
        TerminalScreenFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    reset() {
        wasm.terminalscreen_reset(this.__wbg_ptr);
    }
    /**
     * @param {number} rows
     * @param {number} cols
     */
    resize(rows, cols) {
        wasm.terminalscreen_resize(this.__wbg_ptr, rows, cols);
    }
    /**
     * @returns {number}
     */
    get rows() {
        const ret = wasm.terminalscreen_rows(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * @param {boolean} with_scrollback
     * @returns {string}
     */
    text(with_scrollback) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.terminalscreen_text(this.__wbg_ptr, with_scrollback);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {string}
     */
    title() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.terminalscreen_title(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {string} chunk
     */
    write(chunk) {
        const ptr0 = passStringToWasm0(chunk, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.terminalscreen_write(this.__wbg_ptr, ptr0, len0);
    }
}
if (Symbol.dispose) TerminalScreen.prototype[Symbol.dispose] = TerminalScreen.prototype.free;

/**
 * The timeline rail bound to `log`, for the page's pointer and keyboard glue.
 */
export class TimelineRail {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        TimelineRailFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_timelinerail_free(ptr, 0);
    }
    /**
     * Dismisses the preview.
     */
    hide() {
        const ret = wasm.timelinerail_hide(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {boolean}
     */
    is_empty() {
        const ret = wasm.timelinerail_is_empty(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @returns {number}
     */
    len() {
        const ret = wasm.timelinerail_len(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * @param {Element} log
     */
    constructor(log) {
        const ret = wasm.timelinerail_new(log);
        this.__wbg_ptr = ret;
        TimelineRailFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Reads the conversation's user turns and redraws the rail and any open preview.
     */
    render() {
        const ret = wasm.timelinerail_render(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Focuses and scrolls to turn `index`.
     * @param {number} index
     * @param {boolean} smooth
     * @returns {boolean}
     */
    seek(index, smooth) {
        const ret = wasm.timelinerail_seek(this.__wbg_ptr, index, smooth);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return ret[0] !== 0;
    }
    /**
     * Shows the preview a mark names.
     * @param {number} start
     * @param {number} end
     */
    show(start, end) {
        const ret = wasm.timelinerail_show(this.__wbg_ptr, start, end);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
}
if (Symbol.dispose) TimelineRail.prototype[Symbol.dispose] = TimelineRail.prototype.free;

/**
 * The transcript bound to the page's `#log`.
 */
export class Transcript {
    static __wrap(ptr) {
        const obj = Object.create(Transcript.prototype);
        obj.__wbg_ptr = ptr;
        TranscriptFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        TranscriptFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_transcript_free(ptr, 0);
    }
    /**
     * Applies one live server event.
     * @param {any} event
     * @param {number} now_ms
     */
    apply(event, now_ms) {
        const ret = wasm.transcript_apply(this.__wbg_ptr, event, now_ms);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Drops every transcript node the model owns, leaving the welcome or page-owned nodes alone.
     */
    clear() {
        const ret = wasm.transcript_clear(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    finish() {
        const ret = wasm.transcript_finish(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @returns {boolean}
     */
    is_empty() {
        const ret = wasm.transcript_is_empty(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {Element} log
     */
    constructor(log) {
        const ret = wasm.transcript_new(log);
        this.__wbg_ptr = ret;
        TranscriptFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    render() {
        const ret = wasm.transcript_render(this.__wbg_ptr);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * Replays the session snapshot; `busy` keeps its running turn open for live events.
     * @param {any} events
     * @param {boolean} busy
     */
    replay(events, busy) {
        const ret = wasm.transcript_replay(this.__wbg_ptr, events, busy);
        if (ret[1]) {
            throw takeFromExternrefTable0(ret[0]);
        }
    }
    /**
     * @param {string | null} [session]
     */
    set_session(session) {
        var ptr0 = isLikeNone(session) ? 0 : passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.transcript_set_session(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @returns {number}
     */
    turn_count() {
        const ret = wasm.transcript_turn_count(this.__wbg_ptr);
        return ret >>> 0;
    }
}
if (Symbol.dispose) Transcript.prototype[Symbol.dispose] = Transcript.prototype.free;

/**
 * The workbench's selected page and side drawer.
 */
export class WorkbenchNav {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        WorkbenchNavFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_workbenchnav_free(ptr, 0);
    }
    /**
     * @returns {string | undefined}
     */
    active_panel_tab() {
        const ret = wasm.workbenchnav_active_panel_tab(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * @returns {boolean}
     */
    close() {
        const ret = wasm.workbenchnav_close(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {string} key
     * @param {boolean} chinese
     * @returns {string | undefined}
     */
    detail(key, chinese) {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchnav_detail(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    /**
     * @returns {string | undefined}
     */
    drawer() {
        const ret = wasm.workbenchnav_drawer(this.__wbg_ptr);
        let v1;
        if (ret[0] !== 0) {
            v1 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v1;
    }
    /**
     * @param {string} key
     * @param {boolean} chinese
     * @returns {string | undefined}
     */
    label(key, chinese) {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchnav_label(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    constructor() {
        const ret = wasm.workbenchnav_new();
        this.__wbg_ptr = ret;
        WorkbenchNavFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * @param {string | null} [key]
     * @returns {Opened}
     */
    open(key) {
        var ptr0 = isLikeNone(key) ? 0 : passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchnav_open(this.__wbg_ptr, ptr0, len0);
        return Opened.__wrap(ret);
    }
    /**
     * Returns the side panel tab the page should record in `freehand.panelTab`.
     * @param {string} key
     * @param {boolean} session
     * @returns {string | undefined}
     */
    open_panel(key, session) {
        const val2 = +session;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchnav_open_panel(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    /**
     * @returns {string}
     */
    selected() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchnav_selected(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {boolean} session
     * @param {boolean} changes
     * @param {boolean} repository
     * @param {boolean} preview
     * @param {string | null} [saved]
     * @returns {string | undefined}
     */
    toggle(session, changes, repository, preview, saved) {
        const val2 = +session;
        const val3 = +changes;
        const val4 = +repository;
        const val5 = +preview;
        var ptr0 = isLikeNone(saved) ? 0 : passStringToWasm0(saved, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchnav_toggle(this.__wbg_ptr, val2, val3, val4, val5, ptr0, len0);
        let v6;
        if (ret[0] !== 0) {
            v6 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v6;
    }
}
if (Symbol.dispose) WorkbenchNav.prototype[Symbol.dispose] = WorkbenchNav.prototype.free;

export class WorkbenchShell {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        WorkbenchShellFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_workbenchshell_free(ptr, 0);
    }
    /**
     * @returns {string}
     */
    actions_json() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchshell_actions_json(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    apply_appearance() {
        wasm.workbenchshell_apply_appearance(this.__wbg_ptr);
    }
    /**
     * A small modal choice owned by Rust: resolve with the chosen value or null.
     * @param {string} title
     * @param {string} detail
     * @param {Array<any>} choices
     * @returns {Promise<any>}
     */
    choose(title, detail, choices) {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(detail, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbenchshell_choose(this.__wbg_ptr, ptr0, len0, ptr1, len1, choices);
        if (ret[2]) {
            throw takeFromExternrefTable0(ret[1]);
        }
        return takeFromExternrefTable0(ret[0]);
    }
    /**
     * @param {KeyboardEvent} event
     * @returns {string}
     */
    chord(event) {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchshell_chord(this.__wbg_ptr, event);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @returns {string}
     */
    default_keys_json() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchshell_default_keys_json(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {string} path
     * @param {number} line
     */
    editor(path, line) {
        const val2 = +line;
        const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        wasm.workbenchshell_editor(this.__wbg_ptr, ptr0, len0, val2);
    }
    /**
     * Write the current draft as `freehand-draft.json`; the object URL lives five seconds.
     */
    export_draft() {
        wasm.workbenchshell_export_draft(this.__wbg_ptr);
    }
    /**
     * @param {string} path
     * @param {string} lines
     * @param {string} line
     */
    feedback(path, lines, line) {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
            ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(lines, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
            ptr2 = passStringToWasm0(line, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len2 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        wasm.workbenchshell_feedback(this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2);
    }
    /**
     * @returns {boolean}
     */
    nav_close() {
        const ret = wasm.workbenchshell_nav_close(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * @param {string} key
     * @param {boolean} chinese
     * @returns {string | undefined}
     */
    nav_label(key, chinese) {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchshell_nav_label(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    /**
     * @param {string} key
     * @param {boolean} session
     * @returns {string | undefined}
     */
    nav_open_panel(key, session) {
        const val2 = +session;
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchshell_nav_open_panel(this.__wbg_ptr, ptr0, len0, val2);
        let v3;
        if (ret[0] !== 0) {
            v3 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v3;
    }
    /**
     * @returns {string}
     */
    nav_selected() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchshell_nav_selected(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {boolean} session
     * @param {boolean} changes
     * @param {boolean} repository
     * @param {boolean} preview
     * @param {string | null} [saved]
     * @returns {string | undefined}
     */
    nav_toggle(session, changes, repository, preview, saved) {
        const val2 = +session;
        const val3 = +changes;
        const val4 = +repository;
        const val5 = +preview;
        var ptr0 = isLikeNone(saved) ? 0 : passStringToWasm0(saved, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchshell_nav_toggle(this.__wbg_ptr, val2, val3, val4, val5, ptr0, len0);
        let v6;
        if (ret[0] !== 0) {
            v6 = getStringFromWasm0(ret[0], ret[1]);
            wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
        }
        return v6;
    }
    /**
     * @param {any} transport
     */
    constructor(transport) {
        const ret = wasm.workbenchshell_new(transport);
        this.__wbg_ptr = ret;
        WorkbenchShellFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * Open a workbench page the way its palette action or shortcut does.
     * @param {string | null} [key]
     */
    open(key) {
        var ptr0 = isLikeNone(key) ? 0 : passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.workbenchshell_open(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @param {string} combo
     * @returns {string}
     */
    pretty(combo) {
        let deferred2_0;
        let deferred2_1;
        try {
            const ptr0 = passStringToWasm0(combo, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len0 = WASM_VECTOR_LEN;
            const ret = wasm.workbenchshell_pretty(this.__wbg_ptr, ptr0, len0);
            deferred2_0 = ret[0];
            deferred2_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
        }
    }
    /**
     * Draw a Settings page into the host the page handed over.
     * @param {string} key
     * @param {Element} host
     * @param {any} options
     * @returns {Promise<any>}
     */
    render(key, host, options) {
        const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbenchshell_render(this.__wbg_ptr, ptr0, len0, host, options);
        return ret;
    }
    /**
     * @param {string | null} [adding]
     */
    reset_models(adding) {
        var ptr0 = isLikeNone(adding) ? 0 : passStringToWasm0(adding, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        var len0 = WASM_VECTOR_LEN;
        wasm.workbenchshell_reset_models(this.__wbg_ptr, ptr0, len0);
    }
    /**
     * @returns {string}
     */
    selected() {
        let deferred1_0;
        let deferred1_1;
        try {
            const ret = wasm.workbenchshell_selected(this.__wbg_ptr);
            deferred1_0 = ret[0];
            deferred1_1 = ret[1];
            return getStringFromWasm0(ret[0], ret[1]);
        } finally {
            wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * @param {boolean} on
     */
    set_recording(on) {
        wasm.workbenchshell_set_recording(this.__wbg_ptr, on);
    }
    sync_keys() {
        wasm.workbenchshell_sync_keys(this.__wbg_ptr);
    }
}
if (Symbol.dispose) WorkbenchShell.prototype[Symbol.dispose] = WorkbenchShell.prototype.free;

/**
 * @returns {Element}
 */
export function app_activity_glyph() {
    const ret = wasm.app_activity_glyph();
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {string} title
 * @param {string} text
 * @param {string} value
 * @param {any} options
 * @returns {Promise<any>}
 */
export function app_ask_text(title, text, value, options) {
    let ptr0, len0, ptr1, len1, ptr2, len2;
    try {
        ptr0 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(value, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_ask_text(ptr0, len0, ptr1, len1, ptr2, len2, options);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {any} state
 * @returns {boolean}
 */
export function app_at_work(state) {
    const ret = wasm.app_at_work(state);
    return ret !== 0;
}

/**
 * @param {string} path
 * @returns {string}
 */
export function app_base_name(path) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.app_base_name(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {Element} node
 */
export function app_bind_reply_images(node) {
    const ret = wasm.app_bind_reply_images(node);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {number} n
 * @returns {Promise<void>}
 */
export function app_branch(n) {
    const ret = wasm.app_branch(n);
    return ret;
}

/**
 * @param {string} text
 * @returns {string}
 */
export function app_cap(text) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.app_cap(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {string} title
 * @param {any} text
 * @param {any} options
 * @returns {Promise<any>}
 */
export function app_choose(title, text, options) {
    const ptr0 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_choose(ptr0, len0, text, options);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

export function app_close_drawer() {
    const ret = wasm.app_close_drawer();
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

export function app_close_menus() {
    wasm.app_close_menus();
}

/**
 * @param {string} title
 * @param {string} text
 * @param {string} action
 * @param {any} options
 * @returns {Promise<any>}
 */
export function app_confirm_dialog(title, text, action, options) {
    let ptr0, len0, ptr1, len1, ptr2, len2;
    try {
        ptr0 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_confirm_dialog(ptr0, len0, ptr1, len1, ptr2, len2, options);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {string} id
 * @param {bigint} n
 * @returns {Promise<any>}
 */
export function app_confirm_rewind(id, n) {
    const val2 = BigInt.asIntN(64, n);
    const ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_confirm_rewind(ptr0, len0, val2);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {Function} menu_from
 * @param {Function} dialog_resolve
 */
export function app_dialogs_bind(menu_from, dialog_resolve) {
    wasm.app_dialogs_bind(menu_from, dialog_resolve);
}

export function app_draw_file_preview() {
    const ret = wasm.app_draw_file_preview();
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {number} seconds
 * @returns {string}
 */
export function app_duration(seconds) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_duration(seconds);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @param {string} effort
 * @returns {string}
 */
export function app_effort_name(effort) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(effort, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.app_effort_name(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {string} sid
 * @param {string} path
 * @param {string} action
 */
export function app_file_action(sid, path, action) {
    let ptr0, len0, ptr1, len1, ptr2, len2;
    try {
        ptr0 = passStringToWasm0(sid, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_file_action(ptr0, len0, ptr1, len1, ptr2, len2);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {Event} event
 */
export function app_file_click(event) {
    const ret = wasm.app_file_click(event);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {Element} anchor
 * @param {string} sid
 * @param {string} path
 * @param {any} extra
 */
export function app_file_menu(anchor, sid, path, extra) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(sid, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_file_menu(anchor, ptr0, len0, ptr1, len1, extra);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {number} n
 * @returns {string}
 */
export function app_file_size(n) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_file_size(n);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @param {string} query
 * @param {number} at
 * @param {number} total
 * @returns {string}
 */
export function app_find_label(query, at, total) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +at;
        const val3 = +total;
        const ptr0 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.app_find_label(ptr0, len0, val2, val3);
        deferred4_0 = ret[0];
        deferred4_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {string} text
 * @param {string} query
 * @returns {Uint32Array}
 */
export function app_find_starts(text, query) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_find_starts(ptr0, len0, ptr1, len1);
    var v3 = getArrayU32FromWasm0(ret[0], ret[1]).slice();
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v3;
}

/**
 * @param {number} at
 * @param {number} total
 * @param {number} by
 * @returns {number}
 */
export function app_find_step(at, total, by) {
    const ret = wasm.app_find_step(at, total, by);
    return ret;
}

/**
 * @param {string} name
 * @returns {Element}
 */
export function app_icon(name) {
    const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_icon(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

export function app_leave_menu() {
    wasm.app_leave_menu();
}

/**
 * @param {DOMRect} anchor
 * @param {number} pop_width
 * @param {number} pop_height
 * @param {number} list_height
 * @param {number} viewport_width
 * @param {number} viewport_height
 * @returns {string}
 */
export function app_model_layout(anchor, pop_width, pop_height, list_height, viewport_width, viewport_height) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_model_layout(anchor, pop_width, pop_height, list_height, viewport_width, viewport_height);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @param {Function} build
 * @param {string} cls
 * @returns {Promise<any>}
 */
export function app_open_dialog(build, cls) {
    const ptr0 = passStringToWasm0(cls, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_open_dialog(build, ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {string} kind
 * @param {string} title
 * @param {any} tools
 * @param {any} body
 */
export function app_open_drawer(kind, title, tools, body) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(kind, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_open_drawer(ptr0, len0, ptr1, len1, tools, body);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {string} glyph
 * @param {string} title
 * @param {string} detail
 * @param {any} actions
 * @returns {Element}
 */
export function app_panel_empty(glyph, title, detail, actions) {
    let ptr0, len0, ptr1, len1, ptr2, len2;
    try {
        ptr0 = passStringToWasm0(glyph, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(detail, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_panel_empty(ptr0, len0, ptr1, len1, ptr2, len2, actions);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

export function app_pick_rewind() {
    wasm.app_pick_rewind();
}

/**
 * @param {number} count
 * @param {string} word
 * @returns {string}
 */
export function app_plural(count, word) {
    let deferred3_0;
    let deferred3_1;
    try {
        const val2 = +count;
        const ptr0 = passStringToWasm0(word, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.app_plural(val2, ptr0, len0);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {Element} anchor
 * @param {any} rows
 * @param {string} cls
 * @returns {any}
 */
export function app_pop_menu(anchor, rows, cls) {
    const ptr0 = passStringToWasm0(cls, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_pop_menu(anchor, rows, ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * @param {string} sid
 * @param {string} path
 */
export function app_preview_file(sid, path) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(sid, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_preview_file(ptr0, len0, ptr1, len1);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {string} path
 * @returns {boolean}
 */
export function app_preview_path_is_image(path) {
    const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_preview_path_is_image(ptr0, len0);
    return ret !== 0;
}

/**
 * @param {string} data_json
 * @param {boolean} source
 * @param {boolean} loading
 * @param {string} error
 * @param {string} info_json
 * @param {boolean} pdf_controls
 * @returns {string}
 */
export function app_preview_plan(data_json, source, loading, error, info_json, pdf_controls) {
    let deferred8_0;
    let deferred8_1;
    try {
        const val4 = +source;
        const val5 = +loading;
        const val6 = +pdf_controls;
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
            ptr0 = passStringToWasm0(data_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(error, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
            ptr2 = passStringToWasm0(info_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len2 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.app_preview_plan(ptr0, len0, val4, val5, ptr1, len1, ptr2, len2, val6);
        var ptr7 = ret[0];
        var len7 = ret[1];
        if (ret[3]) {
            ptr7 = 0; len7 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred8_0 = ptr7;
        deferred8_1 = len7;
        return getStringFromWasm0(ptr7, len7);
    } finally {
        wasm.__wbindgen_free(deferred8_0, deferred8_1, 1);
    }
}

/**
 * @param {any} view
 * @param {any} hooks
 */
export function app_previews_bind(view, hooks) {
    const ret = wasm.app_previews_bind(view, hooks);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {DOMRect} anchor
 * @param {number} pop_width
 * @param {number} pop_height
 * @param {number} list_height
 * @param {number} viewport_width
 * @param {number} viewport_height
 * @returns {string}
 */
export function app_project_layout(anchor, pop_width, pop_height, list_height, viewport_width, viewport_height) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_project_layout(anchor, pop_width, pop_height, list_height, viewport_width, viewport_height);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @returns {Promise<void>}
 */
export function app_refresh_changed() {
    const ret = wasm.app_refresh_changed();
    return ret;
}

export function app_refresh_changed_soon() {
    wasm.app_refresh_changed_soon();
}

/**
 * @param {string} path
 * @param {any} body
 * @returns {Promise<any>}
 */
export function app_request(path, body) {
    const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_request(ptr0, len0, body);
    return ret;
}

/**
 * @param {number} n
 * @param {string} text
 * @returns {Promise<void>}
 */
export function app_rewind(n, text) {
    const val2 = +n;
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_rewind(val2, ptr0, len0);
    return ret;
}

/**
 * @param {any} data
 */
export function app_set_changes(data) {
    wasm.app_set_changes(data);
}

/**
 * @param {string | null} [path]
 * @param {string | null} [home]
 * @returns {string}
 */
export function app_short_path(path, home) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = isLikeNone(path) ? 0 : passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = isLikeNone(home) ? 0 : passStringToWasm0(home, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.app_short_path(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {string | null | undefined} commit
 * @param {string | null | undefined} to
 * @param {boolean} background
 * @returns {Promise<void>}
 */
export function app_show_changes(commit, to, background) {
    const val3 = +background;
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = isLikeNone(commit) ? 0 : passStringToWasm0(commit, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = isLikeNone(to) ? 0 : passStringToWasm0(to, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_show_changes(ptr0, len0, ptr1, len1, val3);
    return ret;
}

/**
 * @returns {Promise<void>}
 */
export function app_show_context() {
    const ret = wasm.app_show_context();
    return ret;
}

/**
 * @param {string} url
 * @param {string} title
 */
export function app_show_picture(url, title) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(url, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(title, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.app_show_picture(ptr0, len0, ptr1, len1);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {any} view
 * @param {any} desktop
 * @param {any} hooks
 */
export function app_start(view, desktop, hooks) {
    const ret = wasm.app_start(view, desktop, hooks);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {Element} anchor
 * @returns {boolean}
 */
export function app_toggle_menu_closed(anchor) {
    const ret = wasm.app_toggle_menu_closed(anchor);
    return ret !== 0;
}

/**
 * @param {number} count
 * @returns {string}
 */
export function app_tokens(count) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_tokens(count);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @param {number} n
 * @param {string} text
 * @returns {Promise<void>}
 */
export function app_try_again(n, text) {
    const val2 = +n;
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.app_try_again(val2, ptr0, len0);
    return ret;
}

/**
 * @returns {Promise<void>}
 */
export function app_undo() {
    const ret = wasm.app_undo();
    return ret;
}

/**
 * @param {any} event
 */
export function app_view_picture(event) {
    wasm.app_view_picture(event);
}

/**
 * @param {Element} pop
 * @param {Element} anchor
 */
export function app_watch_menu(pop, anchor) {
    const ret = wasm.app_watch_menu(pop, anchor);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @param {number} timestamp
 * @returns {string}
 */
export function app_when(timestamp) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.app_when(timestamp);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * Remove a conversation address with a push, so Back returns to the page before it.
 * @param {string} hash
 * @param {string} pathname
 * @returns {boolean}
 */
export function apply_clear_session_url(hash, pathname) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(hash, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(pathname, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.apply_clear_session_url(ptr0, len0, ptr1, len1);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return ret[0] !== 0;
}

/**
 * Push the conversation address when it changed. Returns whether a push happened.
 * @param {string} hash
 * @param {string} session
 * @returns {boolean}
 */
export function apply_open_session_url(hash, session) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(hash, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.apply_open_session_url(ptr0, len0, ptr1, len1);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return ret[0] !== 0;
}

/**
 * @param {any} adapters
 * @param {any} status
 * @returns {Promise<void>}
 */
export function boot_page(adapters, status) {
    const ret = wasm.boot_page(adapters, status);
    return ret;
}

/**
 * The URL `history.pushState` needs when leaving a conversation.
 * @param {string} hash
 * @param {string} pathname
 * @returns {string | undefined}
 */
export function clear_session_url(hash, pathname) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(hash, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(pathname, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.clear_session_url(ptr0, len0, ptr1, len1);
    let v3;
    if (ret[0] !== 0) {
        v3 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v3;
}

/**
 * A code block's markup, without the surrounding fence.
 * @param {string} code
 * @param {string} lang
 * @returns {string}
 */
export function code_block(code, lang) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(code, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(lang, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.code_block(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @returns {any}
 */
export function composer_command_rows() {
    const ret = wasm.composer_command_rows();
    return ret;
}

/**
 * A unified diff as one block per file.
 * @param {string} patch
 * @param {boolean} split
 * @returns {string}
 */
export function diff_html(patch, split) {
    let deferred3_0;
    let deferred3_1;
    try {
        const val2 = +split;
        const ptr0 = passStringToWasm0(patch, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.diff_html(ptr0, len0, val2);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {string} text
 * @param {string} local_json
 * @param {string} server_json
 * @returns {string}
 */
export function dispatch_classify(text, local_json, server_json) {
    let deferred4_0;
    let deferred4_1;
    try {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
            ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(local_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
            ptr2 = passStringToWasm0(server_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len2 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.dispatch_classify(ptr0, len0, ptr1, len1, ptr2, len2);
        deferred4_0 = ret[0];
        deferred4_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * Stop trying a failed icon in this page, and replace the current one with a local globe.
 * @param {string} host
 * @returns {string}
 */
export function favicon_fallback(host) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(host, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.favicon_fallback(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * The same file-type icon in links, attachments, and preview tabs.
 * @param {string} path
 * @returns {string}
 */
export function file_icon(path) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.file_icon(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * `window.freehandLanguage`: set `"zh"` or `"en"` and translate the chrome already on the page.
 * @param {string} value
 */
export function freehandLanguage(value) {
    const ptr0 = passStringToWasm0(value, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    wasm.freehandLanguage(ptr0, len0);
}

/**
 * The page's `freehandOutline(d, step)`: `[[x, y], …]`, or `null` for data the browser must measure.
 * @param {string} d
 * @param {number | null} [step]
 * @returns {Array<any> | undefined}
 */
export function freehandOutline(d, step) {
    const val2 = +(isLikeNone(step) ? 0 : step);
    const ptr0 = passStringToWasm0(d, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.freehandOutline(ptr0, len0, !isLikeNone(step), val2);
    return ret;
}

/**
 * The page's `freehandPen(path, step = .5)`.
 * @param {Element} path
 * @param {number | null} [step]
 * @returns {PenHandle}
 */
export function freehandPen(path, step) {
    const ret = wasm.freehandPen(path, !isLikeNone(step), isLikeNone(step) ? 0 : step);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return PenHandle.__wrap(ret[0]);
}

/**
 * The page's `freehandWelcomeMotion(box)`: returns whether it started playing.
 * @param {Element} box_
 * @returns {boolean}
 */
export function freehandWelcomeMotion(box_) {
    const ret = wasm.freehandWelcomeMotion(box_);
    return ret !== 0;
}

/**
 * Token colours for a language the page knows, preserving every character.
 * @param {string} code
 * @param {string} lang
 * @returns {string}
 */
export function highlight(code, lang) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(code, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(lang, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.highlight(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * One paragraph or heading's inline markup.
 * @param {string} source
 * @returns {string}
 */
export function inline(source) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.inline(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * Install the mutation observer without changing the language (for a loader that translates later).
 */
export function installI18n() {
    wasm.installI18n();
}

/**
 * Install the page's saved-state seam after `window.freehandSavedState` exists and before the page's
 * own scripts run. `adapters` supplies the three receiver-forwarding wrappers from `loader.js`.
 * @param {any} adapters
 */
export function install_saved_state(adapters) {
    const ret = wasm.install_saved_state(adapters);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * The language a preview or diff colours a path as, or an empty string.
 * @param {string} path
 * @returns {string}
 */
export function lang_of(path) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(path, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.lang_of(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @returns {string | undefined}
 */
export function location_hash() {
    const ret = wasm.location_hash();
    let v1;
    if (ret[0] !== 0) {
        v1 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v1;
}

/**
 * @returns {string | undefined}
 */
export function location_pathname() {
    const ret = wasm.location_pathname();
    let v1;
    if (ret[0] !== 0) {
        v1 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v1;
}

/**
 * The model's Markdown as the page shows it.
 * @param {string} source
 * @returns {string}
 */
export function markdown(source) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.markdown(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * Native MathML for the page's TeX subset, or escaped source.
 * @param {string} source
 * @param {boolean} display
 * @param {boolean} block
 * @returns {string}
 */
export function math_html(source, display, block) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +display;
        const val3 = +block;
        const ptr0 = passStringToWasm0(source, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.math_html(ptr0, len0, val2, val3);
        deferred4_0 = ret[0];
        deferred4_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {string} input_json
 * @returns {string}
 */
export function model_rows(input_json) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(input_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.model_rows(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {string} input_json
 * @returns {string}
 */
export function notification_route(input_json) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(input_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.notification_route(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * The URL `history.pushState` needs when a conversation opens, or `None` when already there.
 * @param {string} hash
 * @param {string} session
 * @returns {string | undefined}
 */
export function open_session_url(hash, session) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(hash, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(session, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.open_session_url(ptr0, len0, ptr1, len1);
    let v3;
    if (ret[0] !== 0) {
        v3 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v3;
}

/**
 * A JSON value for the desktop backup, parsed back so JavaScript receives an object, not text.
 * @param {string} text
 * @returns {any}
 */
export function parse_json(text) {
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.parse_json(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

/**
 * Renders `key` into `host` when this module owns that settings body. Returns false for the others.
 * @param {Element} host
 * @param {string} key
 * @param {string} data_json
 * @returns {boolean}
 */
export function render_settings(host, key, data_json) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(data_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.render_settings(host, ptr0, len0, ptr1, len1);
    return ret !== 0;
}

/**
 * @param {string | null | undefined} tab
 * @param {string | null | undefined} adding
 * @param {any} host
 * @returns {Promise<void>}
 */
export function settings_open(tab, adding, host) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = isLikeNone(tab) ? 0 : passStringToWasm0(tab, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = isLikeNone(adding) ? 0 : passStringToWasm0(adding, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.settings_open(ptr0, len0, ptr1, len1, host);
    return ret;
}

/**
 * The page's `splashStart`: returns whether this tab started the animation.
 * @returns {boolean}
 */
export function splashStart() {
    const ret = wasm.splashStart();
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return ret[0] !== 0;
}

/**
 * The page's `keyInput(event, screen)`; the screen reduces to its application-cursor mode.
 * @param {KeyboardEvent} event
 * @param {boolean} app_cursor
 * @returns {string}
 */
export function terminalKeyInput(event, app_cursor) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.terminalKeyInput(event, app_cursor);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * The page's `render(screen, node)`.
 * @param {TerminalScreen} screen
 * @param {Element} node
 */
export function terminalRender(screen, node) {
    _assertClass(screen, TerminalScreen);
    const ret = wasm.terminalRender(screen.__wbg_ptr, node);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

/**
 * @returns {string}
 */
export function terminal_clear_input() {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.terminal_clear_input();
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * The bytes a real key event sends, or empty when the browser should keep the event.
 * @param {KeyboardEvent} event
 * @param {boolean} has_selection
 * @param {boolean} app_cursor
 * @returns {string}
 */
export function terminal_key_action(event, has_selection, app_cursor) {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.terminal_key_action(event, has_selection, app_cursor);
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * @param {string} text
 * @param {boolean} bracketed
 * @returns {string}
 */
export function terminal_paste(text, bracketed) {
    let deferred3_0;
    let deferred3_1;
    try {
        const val2 = +bracketed;
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminal_paste(ptr0, len0, val2);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {number | null | undefined} exit
 * @param {string} cwd_short
 * @param {boolean} chinese
 * @returns {string}
 */
export function terminal_status(exit, cwd_short, chinese) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +(isLikeNone(exit) ? Number.MAX_SAFE_INTEGER : (exit) >> 0);
        const val3 = +chinese;
        const ptr0 = passStringToWasm0(cwd_short, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.terminal_status(val2, ptr0, len0, val3);
        deferred4_0 = ret[0];
        deferred4_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {string} id
 * @param {string} key
 * @param {string} combo
 * @param {string} bindings
 * @returns {boolean}
 */
export function validate_shortcut(id, key, combo, bindings) {
    let ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3;
    try {
        ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(combo, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
        ptr3 = passStringToWasm0(bindings, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len3 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr3) { wasm.__wbindgen_free(ptr3, len3 * 1, 1); }
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.validate_shortcut(ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3);
    return ret !== 0;
}

/**
 * The packaged module's version, so the page can tell a loaded build from a stale one.
 * @returns {string}
 */
export function version() {
    let deferred1_0;
    let deferred1_1;
    try {
        const ret = wasm.version();
        deferred1_0 = ret[0];
        deferred1_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred1_0, deferred1_1, 1);
    }
}

/**
 * Branches matching the dialog's search, as a JSON array.
 * @param {string} branches_json
 * @param {string} query
 * @returns {string}
 */
export function workbench_branch_filter(branches_json, query) {
    let deferred4_0;
    let deferred4_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(branches_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(query, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_branch_filter(ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * The branch dialog's next focus, or -1 when nothing matches.
 * @param {number} len
 * @param {number} at
 * @param {string} key
 * @returns {number}
 */
export function workbench_branch_focus(len, at, key) {
    const val2 = +len;
    const val3 = +at;
    const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_branch_focus(val2, val3, ptr0, len0);
    return ret;
}

/**
 * @param {string} provider
 * @param {boolean} gateway
 * @param {string} api_base
 * @returns {boolean}
 */
export function workbench_chatgpt_endpoint_ok(provider, gateway, api_base) {
    const val3 = +gateway;
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(provider, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(api_base, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.workbench_chatgpt_endpoint_ok(ptr0, len0, val3, ptr1, len1);
    return ret !== 0;
}

/**
 * Validate the scripts editor and return the rows the route stores.
 * @param {string} scripts_json
 * @returns {string}
 */
export function workbench_clean_scripts(scripts_json) {
    let deferred3_0;
    let deferred3_1;
    try {
        const ptr0 = passStringToWasm0(scripts_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_clean_scripts(ptr0, len0);
        var ptr2 = ret[0];
        var len2 = ret[1];
        if (ret[3]) {
            ptr2 = 0; len2 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {string} id
 * @param {string} typed
 * @returns {boolean}
 */
export function workbench_cleanup_matches(id, typed) {
    let ptr0, len0, ptr1, len1;
    try {
        ptr0 = passStringToWasm0(id, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(typed, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.workbench_cleanup_matches(ptr0, len0, ptr1, len1);
    return ret !== 0;
}

/**
 * @param {string} name
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_confirm_delete_connection(name, chinese) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_confirm_delete_connection(ptr0, len0, val2);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_confirm_discard_changes(chinese) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ret = wasm.workbench_confirm_discard_changes(chinese);
        var ptr1 = ret[0];
        var len1 = ret[1];
        if (ret[3]) {
            ptr1 = 0; len1 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred2_0 = ptr1;
        deferred2_1 = len1;
        return getStringFromWasm0(ptr1, len1);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {string} name
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_confirm_remove_skill(name, chinese) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_confirm_remove_skill(ptr0, len0, val2);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_confirm_replace_skill(chinese) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ret = wasm.workbench_confirm_replace_skill(chinese);
        var ptr1 = ret[0];
        var len1 = ret[1];
        if (ret[3]) {
            ptr1 = 0; len1 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred2_0 = ptr1;
        deferred2_1 = len1;
        return getStringFromWasm0(ptr1, len1);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * @param {string} name
 * @returns {boolean}
 */
export function workbench_connection_name_valid(name) {
    const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_connection_name_valid(ptr0, len0);
    return ret !== 0;
}

/**
 * The saved connection's row status, as JSON.
 * @param {string} profile_json
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_connection_status(profile_json, chinese) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val2 = +chinese;
        const ptr0 = passStringToWasm0(profile_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_connection_status(ptr0, len0, val2);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @returns {number}
 */
export function workbench_connections_max() {
    const ret = wasm.workbench_connections_max();
    return ret >>> 0;
}

/**
 * The page's stock shortcut for an action key.
 * @param {string} action
 * @returns {string | undefined}
 */
export function workbench_default_key(action) {
    const ptr0 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_default_key(ptr0, len0);
    let v2;
    if (ret[0] !== 0) {
        v2 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v2;
}

/**
 * The shortcut actions the page ships with, in its declaration order.
 * @returns {string[]}
 */
export function workbench_default_key_actions() {
    const ret = wasm.workbench_default_key_actions();
    var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v1;
}

/**
 * @param {string} root
 * @param {string} base
 * @param {boolean} chinese
 * @returns {string}
 */
export function workbench_file_top_label(root, base, chinese) {
    let deferred4_0;
    let deferred4_1;
    try {
        const val3 = +chinese;
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(root, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(base, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_file_top_label(ptr0, len0, ptr1, len1, val3);
        deferred4_0 = ret[0];
        deferred4_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}

/**
 * @param {string} index
 * @returns {boolean}
 */
export function workbench_git_can_stage(index) {
    const ptr0 = passStringToWasm0(index, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_git_can_stage(ptr0, len0);
    return ret !== 0;
}

/**
 * The confirmation for a Git action, as JSON, or empty when the action is immediate.
 * @param {string} action
 * @param {string} branch
 * @param {string} target
 * @param {string} paths_json
 * @param {boolean} chinese
 * @returns {string | undefined}
 */
export function workbench_git_confirmation(action, branch, target, paths_json, chinese) {
    const val5 = +chinese;
    let ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3;
    try {
        ptr0 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len0 = WASM_VECTOR_LEN;
        ptr1 = passStringToWasm0(branch, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len1 = WASM_VECTOR_LEN;
        ptr2 = passStringToWasm0(target, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len2 = WASM_VECTOR_LEN;
        ptr3 = passStringToWasm0(paths_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        len3 = WASM_VECTOR_LEN;
    } catch (e) {
        if (ptr3) { wasm.__wbindgen_free(ptr3, len3 * 1, 1); }
        if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
        if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
        if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
        throw e;
    }
    const ret = wasm.workbench_git_confirmation(ptr0, len0, ptr1, len1, ptr2, len2, ptr3, len3, val5);
    if (ret[3]) {
        throw takeFromExternrefTable0(ret[2]);
    }
    let v6;
    if (ret[0] !== 0) {
        v6 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v6;
}

/**
 * @param {string} files_json
 * @returns {boolean}
 */
export function workbench_git_conflicts(files_json) {
    const ptr0 = passStringToWasm0(files_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_git_conflicts(ptr0, len0);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return ret[0] !== 0;
}

/**
 * @param {string} action
 * @returns {boolean}
 */
export function workbench_git_needs_confirmation(action) {
    const ptr0 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_git_needs_confirmation(ptr0, len0);
    return ret !== 0;
}

/**
 * @param {string} action
 * @returns {boolean}
 */
export function workbench_git_needs_message(action) {
    const ptr0 = passStringToWasm0(action, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_git_needs_message(ptr0, len0);
    return ret !== 0;
}

/**
 * `f.index + f.worktree`, trimmed, with the page's `M` fallback.
 * @param {string} index
 * @param {string} worktree
 * @returns {string}
 */
export function workbench_git_status(index, worktree) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(index, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(worktree, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_git_status(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {string} code
 * @returns {string}
 */
export function workbench_git_status_class(code) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(code, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_git_status_class(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * The Git panel's tabs in drawing order.
 * @returns {string[]}
 */
export function workbench_git_tabs() {
    const ret = wasm.workbench_git_tabs();
    var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v1;
}

/**
 * Empty for a JSON object, else the page's field error.
 * @param {string} text
 * @returns {boolean}
 */
export function workbench_json_object(text) {
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_json_object(ptr0, len0);
    return ret !== 0;
}

/**
 * @param {string} name
 * @returns {boolean}
 */
export function workbench_key_variable_valid(name) {
    const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_key_variable_valid(ptr0, len0);
    return ret !== 0;
}

/**
 * A side panel tab's visible label.
 * @param {string} key
 * @param {boolean} chinese
 * @returns {string | undefined}
 */
export function workbench_panel_label(key, chinese) {
    const val2 = +chinese;
    const ptr0 = passStringToWasm0(key, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_panel_label(ptr0, len0, val2);
    let v3;
    if (ret[0] !== 0) {
        v3 = getStringFromWasm0(ret[0], ret[1]);
        wasm.__wbindgen_free(ret[0], ret[1] * 1, 1);
    }
    return v3;
}

/**
 * The side panel's tab keys in the order the page draws them.
 * @returns {string[]}
 */
export function workbench_panel_tabs() {
    const ret = wasm.workbench_panel_tabs();
    var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v1;
}

/**
 * The validated and cookie-safe local preview address, as JSON.
 * @param {string} typed
 * @param {string} page_hostname
 * @param {string} page_port
 * @returns {string}
 */
export function workbench_preview_address(typed, page_hostname, page_port) {
    let deferred5_0;
    let deferred5_1;
    try {
        let ptr0, len0, ptr1, len1, ptr2, len2;
        try {
            ptr0 = passStringToWasm0(typed, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(page_hostname, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
            ptr2 = passStringToWasm0(page_port, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len2 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr2) { wasm.__wbindgen_free(ptr2, len2 * 1, 1); }
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_preview_address(ptr0, len0, ptr1, len1, ptr2, len2);
        var ptr4 = ret[0];
        var len4 = ret[1];
        if (ret[3]) {
            ptr4 = 0; len4 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred5_0 = ptr4;
        deferred5_1 = len4;
        return getStringFromWasm0(ptr4, len4);
    } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
    }
}

/**
 * Number of pages in command-palette order, so the page need not repeat the list.
 * @returns {number}
 */
export function workbench_section_count() {
    const ret = wasm.workbench_section_count();
    return ret >>> 0;
}

/**
 * The workbench page keys in command-palette order.
 * @returns {string[]}
 */
export function workbench_sections() {
    const ret = wasm.workbench_sections();
    var v1 = getArrayJsValueFromWasm0(ret[0], ret[1]);
    wasm.__wbindgen_free(ret[0], ret[1] * 4, 4);
    return v1;
}

/**
 * The one sentence under a skill's name.
 * @param {string} text
 * @returns {string}
 */
export function workbench_skill_about(text) {
    let deferred2_0;
    let deferred2_1;
    try {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        const len0 = WASM_VECTOR_LEN;
        const ret = wasm.workbench_skill_about(ptr0, len0);
        deferred2_0 = ret[0];
        deferred2_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred2_0, deferred2_1, 1);
    }
}

/**
 * The editor name a pasted or imported SKILL.md gets.
 * @param {string} filename
 * @param {string} text
 * @returns {string}
 */
export function workbench_skill_import_name(filename, text) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(filename, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_skill_import_name(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @returns {number}
 */
export function workbench_skill_max_bytes() {
    const ret = wasm.workbench_skill_max_bytes();
    return ret >>> 0;
}

/**
 * @param {string} name
 * @returns {boolean}
 */
export function workbench_skill_name_valid(name) {
    const ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_skill_name_valid(ptr0, len0);
    return ret !== 0;
}

/**
 * @param {string} text
 * @returns {boolean}
 */
export function workbench_skill_text_valid(text) {
    const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.workbench_skill_text_valid(ptr0, len0);
    return ret !== 0;
}

/**
 * Empty when the submit may go on, else the sentence to show.
 * @param {string} name
 * @param {string} text
 * @param {boolean} exists
 * @param {boolean} editing
 * @returns {string}
 */
export function workbench_skill_validate(name, text, exists, editing) {
    let deferred5_0;
    let deferred5_1;
    try {
        const val3 = +exists;
        const val4 = +editing;
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(name, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_skill_validate(ptr0, len0, ptr1, len1, val3, val4);
        deferred5_0 = ret[0];
        deferred5_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred5_0, deferred5_1, 1);
    }
}

/**
 * @param {string} input
 * @param {string} date
 * @returns {string}
 */
export function workbench_suggest_branch(input, date) {
    let deferred3_0;
    let deferred3_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(input, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(date, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_suggest_branch(ptr0, len0, ptr1, len1);
        deferred3_0 = ret[0];
        deferred3_1 = ret[1];
        return getStringFromWasm0(ret[0], ret[1]);
    } finally {
        wasm.__wbindgen_free(deferred3_0, deferred3_1, 1);
    }
}

/**
 * @param {string} taken_json
 * @param {string} proposed
 * @returns {string}
 */
export function workbench_unique_name(taken_json, proposed) {
    let deferred4_0;
    let deferred4_1;
    try {
        let ptr0, len0, ptr1, len1;
        try {
            ptr0 = passStringToWasm0(taken_json, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len0 = WASM_VECTOR_LEN;
            ptr1 = passStringToWasm0(proposed, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            len1 = WASM_VECTOR_LEN;
        } catch (e) {
            if (ptr1) { wasm.__wbindgen_free(ptr1, len1 * 1, 1); }
            if (ptr0) { wasm.__wbindgen_free(ptr0, len0 * 1, 1); }
            throw e;
        }
        const ret = wasm.workbench_unique_name(ptr0, len0, ptr1, len1);
        var ptr3 = ret[0];
        var len3 = ret[1];
        if (ret[3]) {
            ptr3 = 0; len3 = 0;
            throw takeFromExternrefTable0(ret[2]);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_free(deferred4_0, deferred4_1, 1);
    }
}
function __wbg_get_imports() {
    const import0 = {
        __proto__: null,
        __wbg_Error_208446807d0d1e30: function(arg0, arg1) {
            const ret = Error(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg___wbindgen_boolean_get_4f1baf9a00be3c74: function(arg0) {
            const v = arg0;
            const ret = typeof(v) === 'boolean' ? v : undefined;
            return isLikeNone(ret) ? 0xFFFFFF : ret ? 1 : 0;
        },
        __wbg___wbindgen_debug_string_f249a2a76caa9a55: function(arg0, arg1) {
            const ret = debugString(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_is_falsy_d864b623500ae65d: function(arg0) {
            const ret = !arg0;
            return ret;
        },
        __wbg___wbindgen_is_function_741ff2bb612836f5: function(arg0) {
            const ret = typeof(arg0) === 'function';
            return ret;
        },
        __wbg___wbindgen_is_null_c22311b1cc228e3a: function(arg0) {
            const ret = arg0 === null;
            return ret;
        },
        __wbg___wbindgen_is_object_8b968c3ab8e96595: function(arg0) {
            const val = arg0;
            const ret = typeof(val) === 'object' && val !== null;
            return ret;
        },
        __wbg___wbindgen_is_undefined_be5b34249ff1fc15: function(arg0) {
            const ret = arg0 === undefined;
            return ret;
        },
        __wbg___wbindgen_jsval_eq_38d7bfbe4cc84039: function(arg0, arg1) {
            const ret = arg0 === arg1;
            return ret;
        },
        __wbg___wbindgen_number_get_934b640d0889af78: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'number' ? obj : undefined;
            getDataViewMemory0().setFloat64((arg0 >>> 0) + 8 * 1, isLikeNone(ret) ? 0 : ret, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, !isLikeNone(ret), true);
        },
        __wbg___wbindgen_rethrow_d953c34c2e20677f: function(arg0) {
            throw arg0;
        },
        __wbg___wbindgen_string_get_7ce8eee7fd327545: function(arg0, arg1) {
            const obj = arg1;
            const ret = typeof(obj) === 'string' ? obj : undefined;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg___wbindgen_throw_4c88d8bf264fd984: function(arg0, arg1) {
            throw new Error(getStringFromWasm0(arg0, arg1));
        },
        __wbg__wbg_cb_unref_09736879a3f67559: function(arg0) {
            arg0._wbg_cb_unref();
        },
        __wbg_abort_f8d1589eb0c65ee2: function(arg0) {
            arg0.abort();
        },
        __wbg_activeElement_6c30fe7fda33ef51: function(arg0) {
            const ret = arg0.activeElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_addEventListener_70e3766f6252144d: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.addEventListener(getStringFromWasm0(arg1, arg2), arg3, arg4 !== 0);
        }, arguments); },
        __wbg_addEventListener_847fd86b8c33ec43: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.addEventListener(getStringFromWasm0(arg1, arg2), arg3);
        }, arguments); },
        __wbg_add_7e9bd3b787a1cfb0: function(arg0, arg1) {
            const ret = arg0.add(arg1);
            return ret;
        },
        __wbg_add_cf82c8d153d93ae1: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.add(getStringFromWasm0(arg1, arg2));
        }, arguments); },
        __wbg_addedNodes_fa6318eda0039548: function(arg0) {
            const ret = arg0.addedNodes;
            return ret;
        },
        __wbg_adoptNode_e846e2870d8df6bb: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.adoptNode(arg1);
            return ret;
        }, arguments); },
        __wbg_after_d06eb2ac2b119baf: function() { return handleError(function (arg0, arg1) {
            arg0.after(arg1);
        }, arguments); },
        __wbg_all_79a70a4b6aca6f9e: function(arg0) {
            const ret = Promise.all(arg0);
            return ret;
        },
        __wbg_altKey_423da1d67b588078: function(arg0) {
            const ret = arg0.altKey;
            return ret;
        },
        __wbg_alt_6811532cac0168fc: function(arg0, arg1) {
            const ret = arg1.alt;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_anchorNode_81b774a750031386: function(arg0) {
            const ret = arg0.anchorNode;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_appendChild_dbf7ad2f48413560: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.appendChild(arg1);
            return ret;
        }, arguments); },
        __wbg_apply_bfe2b07b146427e2: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.apply(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_assign_6b6bb30388088072: function(arg0, arg1) {
            const ret = Object.assign(arg0, arg1);
            return ret;
        },
        __wbg_blob_00496e3276756b57: function() { return handleError(function (arg0) {
            const ret = arg0.blob();
            return ret;
        }, arguments); },
        __wbg_blur_c2856e0bcfec2cc0: function() { return handleError(function (arg0) {
            arg0.blur();
        }, arguments); },
        __wbg_body_5f971cbc6950ca4f: function(arg0) {
            const ret = arg0.body;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_bottom_fd840749aac1de6e: function(arg0) {
            const ret = arg0.bottom;
            return ret;
        },
        __wbg_button_653210370515dd71: function(arg0) {
            const ret = arg0.button;
            return ret;
        },
        __wbg_call_23089ef18de8d8c3: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            const ret = arg0.call(arg1, arg2, arg3, arg4, arg5);
            return ret;
        }, arguments); },
        __wbg_call_275b78b3b6520b92: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.call(arg1, arg2, arg3, arg4);
            return ret;
        }, arguments); },
        __wbg_call_40b008ba32f73991: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.call(arg1);
            return ret;
        }, arguments); },
        __wbg_call_a410eb4b59ed5965: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.call(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_call_ef0a4c94f5b4f71c: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.call(arg1, arg2, arg3, arg4, arg5, arg6);
            return ret;
        }, arguments); },
        __wbg_call_fc92fee6137d452d: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.call(arg1, arg2, arg3);
            return ret;
        }, arguments); },
        __wbg_cancelAnimationFrame_c0d19c5f7cfd7aae: function() { return handleError(function (arg0, arg1) {
            arg0.cancelAnimationFrame(arg1);
        }, arguments); },
        __wbg_checked_3f95ede4ece3a2c2: function(arg0) {
            const ret = arg0.checked;
            return ret;
        },
        __wbg_childElementCount_86fe9ddc618f0671: function(arg0) {
            const ret = arg0.childElementCount;
            return ret;
        },
        __wbg_childNodes_4a28c927bffc821b: function(arg0) {
            const ret = arg0.childNodes;
            return ret;
        },
        __wbg_children_5767547ca7e1c276: function(arg0) {
            const ret = arg0.children;
            return ret;
        },
        __wbg_classList_97e966c261669b85: function(arg0) {
            const ret = arg0.classList;
            return ret;
        },
        __wbg_clearInterval_75e54e39df78e754: function(arg0, arg1) {
            arg0.clearInterval(arg1);
        },
        __wbg_clearTimeout_fd2c5dfcf4c67f84: function(arg0, arg1) {
            arg0.clearTimeout(arg1);
        },
        __wbg_click_c6eff13daacf9806: function(arg0) {
            arg0.click();
        },
        __wbg_clientHeight_b40e8971aed9fa2b: function(arg0) {
            const ret = arg0.clientHeight;
            return ret;
        },
        __wbg_clientLeft_c7af5013c687b778: function(arg0) {
            const ret = arg0.clientLeft;
            return ret;
        },
        __wbg_clientTop_e30b3713fd182206: function(arg0) {
            const ret = arg0.clientTop;
            return ret;
        },
        __wbg_clientWidth_269ea87f17b863bf: function(arg0) {
            const ret = arg0.clientWidth;
            return ret;
        },
        __wbg_clientX_7207eed549b03753: function(arg0) {
            const ret = arg0.clientX;
            return ret;
        },
        __wbg_clientY_3371139730cd6f74: function(arg0) {
            const ret = arg0.clientY;
            return ret;
        },
        __wbg_clipboardData_40289949920202d6: function(arg0) {
            const ret = arg0.clipboardData;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_cloneNode_70249c8beed88ee3: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.cloneNode(arg1 !== 0);
            return ret;
        }, arguments); },
        __wbg_close_4c46ff8802ca60e6: function(arg0) {
            arg0.close();
        },
        __wbg_close_8aea993aceac2ad9: function(arg0) {
            arg0.close();
        },
        __wbg_close_8fd1fa1823bd1120: function(arg0) {
            arg0.close();
        },
        __wbg_closest_39824b16065066bc: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.closest(getStringFromWasm0(arg1, arg2));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_code_f0359f3273037430: function(arg0, arg1) {
            const ret = arg1.code;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_complete_0e7a92600338e7ab: function(arg0) {
            const ret = arg0.complete;
            return ret;
        },
        __wbg_composer_new: function(arg0) {
            const ret = Composer.__wrap(arg0);
            return ret;
        },
        __wbg_construct_8670bb4c2b062969: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.construct(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_contains_743aa7c94499c269: function(arg0, arg1) {
            const ret = arg0.contains(arg1);
            return ret;
        },
        __wbg_contains_e732af46e8cdbd31: function(arg0, arg1, arg2) {
            const ret = arg0.contains(getStringFromWasm0(arg1, arg2));
            return ret;
        },
        __wbg_content_6fed93ca1fd29f06: function(arg0) {
            const ret = arg0.content;
            return ret;
        },
        __wbg_createElementNS_2f7464180077e8e4: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            const ret = arg0.createElementNS(arg1 === 0 ? undefined : getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4));
            return ret;
        }, arguments); },
        __wbg_createElement_de4a31ed2fb252be: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.createElement(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_createObjectURL_45693a1454d24dac: function() { return handleError(function (arg0, arg1) {
            const ret = URL.createObjectURL(arg1);
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_createTextNode_2b48c3fc75dfcc67: function(arg0, arg1, arg2) {
            const ret = arg0.createTextNode(getStringFromWasm0(arg1, arg2));
            return ret;
        },
        __wbg_crypto_56d59c4d711676e1: function() { return handleError(function (arg0) {
            const ret = arg0.crypto;
            return ret;
        }, arguments); },
        __wbg_ctrlKey_97b77227d0599549: function(arg0) {
            const ret = arg0.ctrlKey;
            return ret;
        },
        __wbg_ctrlKey_b7978e4cf78dc62b: function(arg0) {
            const ret = arg0.ctrlKey;
            return ret;
        },
        __wbg_currentSrc_2fe48dce70221653: function(arg0, arg1) {
            const ret = arg1.currentSrc;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_dataTransfer_3f478a3e477952f6: function(arg0) {
            const ret = arg0.dataTransfer;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_data_6e394f8166463083: function(arg0, arg1) {
            const ret = arg1.data;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_data_c7e5e8500f1bca2f: function(arg0) {
            const ret = arg0.data;
            return ret;
        },
        __wbg_defaultPrevented_edf7dc3a28cfa603: function(arg0) {
            const ret = arg0.defaultPrevented;
            return ret;
        },
        __wbg_defaultView_a5c6f4959014ed14: function(arg0) {
            const ret = arg0.defaultView;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_defineProperty_a5a9526e5e4e6fd7: function(arg0, arg1, arg2) {
            const ret = Object.defineProperty(arg0, arg1, arg2);
            return ret;
        },
        __wbg_deleteProperty_3ad7a085da623822: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.deleteProperty(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_deltaMode_d2ba7673c0228446: function(arg0) {
            const ret = arg0.deltaMode;
            return ret;
        },
        __wbg_deltaY_37dc0a54748a91f4: function(arg0) {
            const ret = arg0.deltaY;
            return ret;
        },
        __wbg_detail_5430271f512678de: function(arg0) {
            const ret = arg0.detail;
            return ret;
        },
        __wbg_disabled_58540afcea424b20: function(arg0) {
            const ret = arg0.disabled;
            return ret;
        },
        __wbg_disabled_c90034232c07f7eb: function(arg0) {
            const ret = arg0.disabled;
            return ret;
        },
        __wbg_disconnect_38f3b2a6de1419ab: function(arg0) {
            arg0.disconnect();
        },
        __wbg_disconnect_cfb0d06aca1c1b50: function(arg0) {
            arg0.disconnect();
        },
        __wbg_dispatchEvent_a2af00ffae37e129: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.dispatchEvent(arg1);
            return ret;
        }, arguments); },
        __wbg_documentElement_5e44e37dd0181a81: function(arg0) {
            const ret = arg0.documentElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_document_3b5c3071b43e97ee: function(arg0) {
            const ret = arg0.document;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_encodeURIComponent_e0d7769acee2dcb5: function(arg0, arg1) {
            const ret = encodeURIComponent(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_error_d1fc0193610e0e39: function(arg0) {
            console.error(arg0);
        },
        __wbg_fetch_21015a0a4570ab44: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.fetch(getStringFromWasm0(arg1, arg2), arg3);
            return ret;
        },
        __wbg_fetch_c30fc2ed77d76a76: function(arg0, arg1, arg2) {
            const ret = arg0.fetch(getStringFromWasm0(arg1, arg2));
            return ret;
        },
        __wbg_files_2d8b9138ca028e2c: function(arg0) {
            const ret = arg0.files;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_files_d7e65f35a3acc89f: function(arg0) {
            const ret = arg0.files;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_firstChild_8ba00f6fe3423297: function(arg0) {
            const ret = arg0.firstChild;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_firstElementChild_a60f6eaf7d453487: function(arg0) {
            const ret = arg0.firstElementChild;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_focus_0a8d513ea5d8338e: function() { return handleError(function (arg0, arg1) {
            arg0.focus(arg1);
        }, arguments); },
        __wbg_focus_3a2c122fe04c7992: function() { return handleError(function (arg0) {
            arg0.focus();
        }, arguments); },
        __wbg_focus_d5e2fdbdb56416f0: function() { return handleError(function (arg0) {
            arg0.focus();
        }, arguments); },
        __wbg_from_eac91875c8a5ffa4: function(arg0) {
            const ret = Array.from(arg0);
            return ret;
        },
        __wbg_getAttribute_c7b80d4010284561: function(arg0, arg1, arg2, arg3) {
            const ret = arg1.getAttribute(getStringFromWasm0(arg2, arg3));
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_getBBox_2db74ff74af616e5: function() { return handleError(function (arg0) {
            const ret = arg0.getBBox();
            return ret;
        }, arguments); },
        __wbg_getBoundingClientRect_329ca748ec918b0c: function(arg0) {
            const ret = arg0.getBoundingClientRect();
            return ret;
        },
        __wbg_getComputedStyle_3be93eadae0000a9: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.getComputedStyle(arg1);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_getData_a7ee5645c60062ce: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg1.getData(getStringFromWasm0(arg2, arg3));
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_getDate_a44b5f4a8c42a3c3: function(arg0) {
            const ret = arg0.getDate();
            return ret;
        },
        __wbg_getElementById_7ee213db584f37b0: function(arg0, arg1, arg2) {
            const ret = arg0.getElementById(getStringFromWasm0(arg1, arg2));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_getFullYear_94114da14f235fca: function(arg0) {
            const ret = arg0.getFullYear();
            return ret;
        },
        __wbg_getItem_49556a3e59cfb688: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg1.getItem(getStringFromWasm0(arg2, arg3));
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_getMonth_a4698d688e95d9bd: function(arg0) {
            const ret = arg0.getMonth();
            return ret;
        },
        __wbg_getPointAtLength_716f3d4903202174: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.getPointAtLength(arg1);
            return ret;
        }, arguments); },
        __wbg_getPropertyValue_c0aae8b8341401f1: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg1.getPropertyValue(getStringFromWasm0(arg2, arg3));
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_getSelection_6b68ef770fc654b3: function() { return handleError(function (arg0) {
            const ret = arg0.getSelection();
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_getSelection_ebbf228892c36d69: function() { return handleError(function (arg0) {
            const ret = arg0.getSelection();
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_getTime_edc91481cbc4cd78: function(arg0) {
            const ret = arg0.getTime();
            return ret;
        },
        __wbg_getTotalLength_88630504018613c9: function(arg0) {
            const ret = arg0.getTotalLength();
            return ret;
        },
        __wbg_get_0c55869fe53c7d14: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_get_2080c49015e35254: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.get(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_get_955bde2b2fe2defa: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_get_d7176cfb76d71114: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_get_unchecked_e6325ad374eff861: function(arg0, arg1) {
            const ret = arg0[arg1 >>> 0];
            return ret;
        },
        __wbg_hasAttribute_3f271bd99815d507: function(arg0, arg1, arg2) {
            const ret = arg0.hasAttribute(getStringFromWasm0(arg1, arg2));
            return ret;
        },
        __wbg_hasFocus_885aa7b7cb2eb167: function() { return handleError(function (arg0) {
            const ret = arg0.hasFocus();
            return ret;
        }, arguments); },
        __wbg_has_2c4d5cf25ec8c1cf: function() { return handleError(function (arg0, arg1) {
            const ret = Reflect.has(arg0, arg1);
            return ret;
        }, arguments); },
        __wbg_has_4a99d06686413834: function(arg0, arg1) {
            const ret = arg0.has(arg1);
            return ret;
        },
        __wbg_hash_20c2dd23244d8e75: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.hash;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_height_35aa51f3a37ca0f6: function(arg0) {
            const ret = arg0.height;
            return ret;
        },
        __wbg_height_ce5f2b5901ba05ab: function(arg0) {
            const ret = arg0.height;
            return ret;
        },
        __wbg_hidden_34dfd3711ef53b31: function(arg0) {
            const ret = arg0.hidden;
            return ret;
        },
        __wbg_hidden_a24b2caa480655e6: function(arg0) {
            const ret = arg0.hidden;
            return ret;
        },
        __wbg_hidePopover_902ba5c504ffbbee: function() { return handleError(function (arg0) {
            arg0.hidePopover();
        }, arguments); },
        __wbg_history_7236bed7324e63c0: function() { return handleError(function (arg0) {
            const ret = arg0.history;
            return ret;
        }, arguments); },
        __wbg_hostname_e42e6cb425d7924e: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.hostname;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_id_2aec05cae0b5abeb: function(arg0, arg1) {
            const ret = arg1.id;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_innerHTML_5596b7e9bb4c4532: function(arg0, arg1) {
            const ret = arg1.innerHTML;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_innerHeight_63bad5524492f70a: function() { return handleError(function (arg0) {
            const ret = arg0.innerHeight;
            return ret;
        }, arguments); },
        __wbg_innerWidth_3bc249efddc56481: function() { return handleError(function (arg0) {
            const ret = arg0.innerWidth;
            return ret;
        }, arguments); },
        __wbg_insertBefore_10ab0c19b463c12b: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.insertBefore(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_instanceof_ClipboardEvent_c4f8f56673b1db0a: function(arg0) {
            let result;
            try {
                result = arg0 instanceof ClipboardEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_DocumentFragment_d3d6377452f1abdc: function(arg0) {
            let result;
            try {
                result = arg0 instanceof DocumentFragment;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_DragEvent_6f36525d948c6b32: function(arg0) {
            let result;
            try {
                result = arg0 instanceof DragEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Element_05dbb22ded594343: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Element;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_FileList_d14f22835518961e: function(arg0) {
            let result;
            try {
                result = arg0 instanceof FileList;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_File_8b277b2875442560: function(arg0) {
            let result;
            try {
                result = arg0 instanceof File;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlButtonElement_93428181d178bf77: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLButtonElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlDialogElement_54a8d2c8636a9adc: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLDialogElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlElement_ea32ea7121e0a496: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlFormElement_d3b1a9ebc7f1a9d3: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLFormElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlImageElement_f22acd64d72ae23a: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLImageElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlInputElement_28751c98d77a5a65: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLInputElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlSelectElement_e8e746c4e56224c9: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLSelectElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_HtmlTextAreaElement_37c6efee878106d5: function(arg0) {
            let result;
            try {
                result = arg0 instanceof HTMLTextAreaElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_KeyboardEvent_c9280788b471ab5f: function(arg0) {
            let result;
            try {
                result = arg0 instanceof KeyboardEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_MouseEvent_32f858aa00d2ed1d: function(arg0) {
            let result;
            try {
                result = arg0 instanceof MouseEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_MutationRecord_a8237c4aa085d6d7: function(arg0) {
            let result;
            try {
                result = arg0 instanceof MutationRecord;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Node_01bbf5179851b46b: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Node;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Object_97e16a01fd368661: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Object;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_PointerEvent_cfcc1acd3e7efc24: function(arg0) {
            let result;
            try {
                result = arg0 instanceof PointerEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Promise_59148c6049d0e3a0: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Promise;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Response_5b0b4f7f1daeae51: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Response;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Set_7768a118d44ac511: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Set;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_SvgElement_51fa5c39c5ec7a52: function(arg0) {
            let result;
            try {
                result = arg0 instanceof SVGElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_SvgPathElement_2a0476e85ccc3f72: function(arg0) {
            let result;
            try {
                result = arg0 instanceof SVGPathElement;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Text_c519cb08a0504f21: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Text;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_WheelEvent_22450e5cf332461f: function(arg0) {
            let result;
            try {
                result = arg0 instanceof WheelEvent;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_instanceof_Window_5cf453f5639aa1a2: function(arg0) {
            let result;
            try {
                result = arg0 instanceof Window;
            } catch (_) {
                result = false;
            }
            const ret = result;
            return ret;
        },
        __wbg_isArray_bcf1376d0d732d08: function(arg0) {
            const ret = Array.isArray(arg0);
            return ret;
        },
        __wbg_isCollapsed_94539f24146e499c: function(arg0) {
            const ret = arg0.isCollapsed;
            return ret;
        },
        __wbg_isComposing_b1e74068b6ff27e2: function(arg0) {
            const ret = arg0.isComposing;
            return ret;
        },
        __wbg_isConnected_c529655b02d009e7: function(arg0) {
            const ret = arg0.isConnected;
            return ret;
        },
        __wbg_isContentEditable_21412032d82cf771: function(arg0) {
            const ret = arg0.isContentEditable;
            return ret;
        },
        __wbg_isSafeInteger_1a35ba4d31e71d38: function(arg0) {
            const ret = Number.isSafeInteger(arg0);
            return ret;
        },
        __wbg_isSameNode_1eda96b84821596e: function(arg0, arg1) {
            const ret = arg0.isSameNode(arg1);
            return ret;
        },
        __wbg_is_2248ff2b575d60c7: function(arg0, arg1) {
            const ret = Object.is(arg0, arg1);
            return ret;
        },
        __wbg_item_5b70fe58b24cf84b: function(arg0, arg1) {
            const ret = arg0.item(arg1 >>> 0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_item_66d2ef77cbc53343: function(arg0, arg1) {
            const ret = arg0.item(arg1 >>> 0);
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_json_8d1f3da8fcd11229: function() { return handleError(function (arg0) {
            const ret = arg0.json();
            return ret;
        }, arguments); },
        __wbg_keyCode_8de649c9821071f4: function(arg0) {
            const ret = arg0.keyCode;
            return ret;
        },
        __wbg_key_63ff854ef83f5a09: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg1.key(arg2 >>> 0);
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_key_76125a528069feff: function(arg0, arg1) {
            const ret = arg1.key;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_key_7c6914554ae2a164: function(arg0, arg1) {
            const ret = arg1.key;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_lang_dc3aa82ee48e3fdc: function(arg0, arg1) {
            const ret = arg1.lang;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_lastElementChild_cba832a7e0f13cff: function(arg0) {
            const ret = arg0.lastElementChild;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_left_9df47701ff317a35: function(arg0) {
            const ret = arg0.left;
            return ret;
        },
        __wbg_length_694310723930d77e: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_9aab85334c5daf3f: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_9f82f041dce0ac51: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_b03a0fabb109b1e9: function(arg0) {
            const ret = arg0.length;
            return ret;
        },
        __wbg_length_ea72997cbff8f351: function() { return handleError(function (arg0) {
            const ret = arg0.length;
            return ret;
        }, arguments); },
        __wbg_localStorage_6827cfe6db14a9f6: function() { return handleError(function (arg0) {
            const ret = arg0.localStorage;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_location_7320782274fc691b: function(arg0) {
            const ret = arg0.location;
            return ret;
        },
        __wbg_matchMedia_b53687d22ec43649: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.matchMedia(getStringFromWasm0(arg1, arg2));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_matches_a47c420646498c64: function(arg0) {
            const ret = arg0.matches;
            return ret;
        },
        __wbg_matches_f3a9298a593d4ea9: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.matches(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_metaKey_33c588e07fd74724: function(arg0) {
            const ret = arg0.metaKey;
            return ret;
        },
        __wbg_name_f721590be23206c9: function(arg0, arg1) {
            const ret = arg1.name;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_naturalHeight_fb7d27a9642e796c: function(arg0) {
            const ret = arg0.naturalHeight;
            return ret;
        },
        __wbg_naturalWidth_c3b5a9ac32cd185e: function(arg0) {
            const ret = arg0.naturalWidth;
            return ret;
        },
        __wbg_navigator_c17f443a6fe5d38d: function(arg0) {
            const ret = arg0.navigator;
            return ret;
        },
        __wbg_newValue_d935f3260be7817a: function(arg0, arg1) {
            const ret = arg1.newValue;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_new_0_36d738a0c8cfac43: function() {
            const ret = new Date();
            return ret;
        },
        __wbg_new_277c27c26f94cbc2: function() { return handleError(function () {
            const ret = new Headers();
            return ret;
        }, arguments); },
        __wbg_new_37eb45aaf5eeb820: function() {
            const ret = new Array();
            return ret;
        },
        __wbg_new_3e95cd7386bb9a6c: function(arg0) {
            const ret = new Date(arg0);
            return ret;
        },
        __wbg_new_5f28518387ad0e34: function() { return handleError(function () {
            const ret = new AbortController();
            return ret;
        }, arguments); },
        __wbg_new_605dcf5f05f590ff: function(arg0) {
            const ret = new Set(arg0);
            return ret;
        },
        __wbg_new_787b9fb330d55d78: function(arg0, arg1) {
            const ret = new Error(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_82c0e92e45295e35: function() { return handleError(function (arg0) {
            const ret = new MutationObserver(arg0);
            return ret;
        }, arguments); },
        __wbg_new_ba40181b3f24ac80: function(arg0, arg1) {
            try {
                var state0 = {a: arg0, b: arg1};
                var cb0 = (arg0, arg1) => {
                    const a = state0.a;
                    state0.a = 0;
                    try {
                        return wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined_______true_(a, state0.b, arg0, arg1);
                    } finally {
                        state0.a = a;
                    }
                };
                const ret = new Promise(cb0);
                return ret;
            } finally {
                state0.a = 0;
            }
        },
        __wbg_new_bdf613c6b0b3d702: function() { return handleError(function (arg0) {
            const ret = new ResizeObserver(arg0);
            return ret;
        }, arguments); },
        __wbg_new_cd4348290afae586: function() {
            const ret = new Object();
            return ret;
        },
        __wbg_new_d259f84070c47acb: function() { return handleError(function () {
            const ret = new FileReader();
            return ret;
        }, arguments); },
        __wbg_new_e7d0531ccb4ed9c3: function() { return handleError(function (arg0, arg1) {
            const ret = new EventSource(getStringFromWasm0(arg0, arg1));
            return ret;
        }, arguments); },
        __wbg_new_f6667bebfb038bfc: function() { return handleError(function (arg0, arg1) {
            const ret = new Event(getStringFromWasm0(arg0, arg1));
            return ret;
        }, arguments); },
        __wbg_new_from_slice_b8daf545a41c6aa0: function(arg0, arg1) {
            const ret = new Uint8Array(getArrayU8FromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_no_args_7dba612d766302e4: function(arg0, arg1) {
            const ret = new Function(getStringFromWasm0(arg0, arg1));
            return ret;
        },
        __wbg_new_typed_e09da9dae6ee5935: function(arg0, arg1) {
            try {
                var state0 = {a: arg0, b: arg1};
                var cb0 = (arg0, arg1) => {
                    const a = state0.a;
                    state0.a = 0;
                    try {
                        return wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined_______true_(a, state0.b, arg0, arg1);
                    } finally {
                        state0.a = a;
                    }
                };
                const ret = new Promise(cb0);
                return ret;
            } finally {
                state0.a = 0;
            }
        },
        __wbg_new_with_event_init_dict_afa9822926033490: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = new CustomEvent(getStringFromWasm0(arg0, arg1), arg2);
            return ret;
        }, arguments); },
        __wbg_new_with_length_a3dc62dea6e2e158: function(arg0) {
            const ret = new Array(arg0 >>> 0);
            return ret;
        },
        __wbg_new_with_options_bdb564c0b1ac6378: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = new Notification(getStringFromWasm0(arg0, arg1), arg2);
            return ret;
        }, arguments); },
        __wbg_new_with_str_sequence_b5ed7b8488f3c1df: function() { return handleError(function (arg0) {
            const ret = new Blob(arg0);
            return ret;
        }, arguments); },
        __wbg_new_with_u8_array_sequence_and_options_164b9b68a2b9e2d5: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = new File(arg0, getStringFromWasm0(arg1, arg2), arg3);
            return ret;
        }, arguments); },
        __wbg_new_with_year_month_day_2b03abbebcc8f077: function(arg0, arg1, arg2) {
            const ret = new Date(arg0 >>> 0, arg1, arg2);
            return ret;
        },
        __wbg_nextElementSibling_758a2a7370bec999: function(arg0) {
            const ret = arg0.nextElementSibling;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_nextSibling_91136dc7a8ec9b09: function(arg0) {
            const ret = arg0.nextSibling;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_nodeType_5c5050c6571c3463: function(arg0) {
            const ret = arg0.nodeType;
            return ret;
        },
        __wbg_nodeValue_31dd9c06701588cb: function(arg0, arg1) {
            const ret = arg1.nodeValue;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_now_043d245551b22f9c: function(arg0) {
            const ret = arg0.now();
            return ret;
        },
        __wbg_now_463ac581d2fc7ea3: function() {
            const ret = Date.now();
            return ret;
        },
        __wbg_observe_0bd2cd721b4e32da: function(arg0, arg1) {
            arg0.observe(arg1);
        },
        __wbg_observe_a20322af4df81e46: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.observe(arg1, arg2);
        }, arguments); },
        __wbg_of_027eb15371aac932: function(arg0) {
            const ret = Array.of(arg0);
            return ret;
        },
        __wbg_of_e7ea0fcd535c1444: function(arg0, arg1) {
            const ret = Array.of(arg0, arg1);
            return ret;
        },
        __wbg_offsetHeight_91ca9e2be23502e5: function(arg0) {
            const ret = arg0.offsetHeight;
            return ret;
        },
        __wbg_offsetParent_8baa85452aecb41b: function(arg0) {
            const ret = arg0.offsetParent;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_offsetTop_18b5450f7d71de7f: function(arg0) {
            const ret = arg0.offsetTop;
            return ret;
        },
        __wbg_offsetWidth_ec7d4ad6adc7e29d: function(arg0) {
            const ret = arg0.offsetWidth;
            return ret;
        },
        __wbg_ok_670a05555db5f713: function(arg0) {
            const ret = arg0.ok;
            return ret;
        },
        __wbg_open_231cf34b636a3195: function(arg0) {
            const ret = arg0.open;
            return ret;
        },
        __wbg_open_df8f03ea7b6074f9: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
            const ret = arg0.open(getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4), getStringFromWasm0(arg5, arg6));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_origin_dafa41a3ee9236b1: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.origin;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_ownerDocument_adefd47fd596fe80: function(arg0) {
            const ret = arg0.ownerDocument;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_parentElement_300cdd39ce1d95f8: function(arg0) {
            const ret = arg0.parentElement;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_parentNode_fe15bcc26df42856: function(arg0) {
            const ret = arg0.parentNode;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_parse_c3f72b5a24f83c01: function() { return handleError(function (arg0, arg1) {
            const ret = JSON.parse(getStringFromWasm0(arg0, arg1));
            return ret;
        }, arguments); },
        __wbg_pathname_19fb9627ab2b1180: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.pathname;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_performance_50e6a3f8dc80bbca: function(arg0) {
            const ret = arg0.performance;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_placeholder_041e5702f049e754: function(arg0, arg1) {
            const ret = arg1.placeholder;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_platform_52fc79c201f26d9a: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.platform;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_pointerId_79742963a7afa662: function(arg0) {
            const ret = arg0.pointerId;
            return ret;
        },
        __wbg_pointerType_c9fa8bdb617406a5: function(arg0, arg1) {
            const ret = arg1.pointerType;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_port_114bc900ca0e4c6d: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.port;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_prepend_8cc622b64e376d5c: function() { return handleError(function (arg0, arg1) {
            arg0.prepend(arg1);
        }, arguments); },
        __wbg_preventDefault_cfb06b02e7406899: function(arg0) {
            arg0.preventDefault();
        },
        __wbg_pushState_2566fa2fdc918d38: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4, arg5) {
            arg0.pushState(arg1, getStringFromWasm0(arg2, arg3), arg4 === 0 ? undefined : getStringFromWasm0(arg4, arg5));
        }, arguments); },
        __wbg_push_c9f4893fc209f768: function(arg0, arg1) {
            const ret = arg0.push(arg1);
            return ret;
        },
        __wbg_querySelectorAll_50069ecfca89cb23: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.querySelectorAll(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_querySelectorAll_6c1bd81d448fb480: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.querySelectorAll(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_querySelectorAll_bd785907acdf7800: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.querySelectorAll(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_querySelector_1555c239948f2bf0: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.querySelector(getStringFromWasm0(arg1, arg2));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_querySelector_72201b7c62dc196b: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.querySelector(getStringFromWasm0(arg1, arg2));
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_queueMicrotask_1e8503a8a690f0a3: function(arg0) {
            const ret = arg0.queueMicrotask;
            return ret;
        },
        __wbg_queueMicrotask_4a1a4d8dd332373b: function(arg0) {
            queueMicrotask(arg0);
        },
        __wbg_queueMicrotask_dafde2da3ffcbaa1: function(arg0, arg1) {
            arg0.queueMicrotask(arg1);
        },
        __wbg_race_d17769ed306b5623: function(arg0) {
            const ret = Promise.race(arg0);
            return ret;
        },
        __wbg_randomUUID_a69650d94112bf65: function(arg0, arg1) {
            const ret = arg1.randomUUID();
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_readAsDataURL_8b810109adad24f8: function() { return handleError(function (arg0, arg1) {
            arg0.readAsDataURL(arg1);
        }, arguments); },
        __wbg_readyState_a65a606eda346fdd: function(arg0) {
            const ret = arg0.readyState;
            return ret;
        },
        __wbg_reject_334b730b3c00849b: function(arg0) {
            const ret = Promise.reject(arg0);
            return ret;
        },
        __wbg_removeAttribute_735f25a801a701e1: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.removeAttribute(getStringFromWasm0(arg1, arg2));
        }, arguments); },
        __wbg_removeChild_d2dc6fc1d6db896b: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.removeChild(arg1);
            return ret;
        }, arguments); },
        __wbg_removeEventListener_4e20bd5fac3de092: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            arg0.removeEventListener(getStringFromWasm0(arg1, arg2), arg3);
        }, arguments); },
        __wbg_removeEventListener_cc543e35b1012a27: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.removeEventListener(getStringFromWasm0(arg1, arg2), arg3, arg4 !== 0);
        }, arguments); },
        __wbg_removeItem_6db621e167d16a1c: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.removeItem(getStringFromWasm0(arg1, arg2));
        }, arguments); },
        __wbg_removeProperty_24e2a492b137f2d7: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg1.removeProperty(getStringFromWasm0(arg2, arg3));
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_remove_12e9b1deffec7d2f: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.remove(getStringFromWasm0(arg1, arg2));
        }, arguments); },
        __wbg_remove_8228e91d7ddbc755: function(arg0) {
            arg0.remove();
        },
        __wbg_removedNodes_7531f0657288e3b6: function(arg0) {
            const ret = arg0.removedNodes;
            return ret;
        },
        __wbg_replaceChildren_5ccc1c3a764d2b8a: function(arg0, arg1) {
            arg0.replaceChildren(...(arg1));
        },
        __wbg_replaceChildren_956c1e736dcc84be: function(arg0, arg1) {
            arg0.replaceChildren(arg1);
        },
        __wbg_replaceChildren_d3f9c1ba5e864e3f: function(arg0) {
            arg0.replaceChildren();
        },
        __wbg_replaceWith_b7c81aac863b2647: function() { return handleError(function (arg0, arg1) {
            arg0.replaceWith(arg1);
        }, arguments); },
        __wbg_requestAnimationFrame_9ba49d36a19ca83c: function() { return handleError(function (arg0, arg1) {
            const ret = arg0.requestAnimationFrame(arg1);
            return ret;
        }, arguments); },
        __wbg_requestSubmit_8e2b4c874a733028: function() { return handleError(function (arg0) {
            arg0.requestSubmit();
        }, arguments); },
        __wbg_resolve_dbf78ab4942478b0: function(arg0) {
            const ret = Promise.resolve(arg0);
            return ret;
        },
        __wbg_result_18db92cd0d0c3bf5: function() { return handleError(function (arg0) {
            const ret = arg0.result;
            return ret;
        }, arguments); },
        __wbg_revokeObjectURL_52940372bc4245cf: function() { return handleError(function (arg0, arg1) {
            URL.revokeObjectURL(getStringFromWasm0(arg0, arg1));
        }, arguments); },
        __wbg_right_87f14139bda7986d: function(arg0) {
            const ret = arg0.right;
            return ret;
        },
        __wbg_scrollHeight_4e4f6d0987910b5b: function(arg0) {
            const ret = arg0.scrollHeight;
            return ret;
        },
        __wbg_scrollHeight_879470691b1201b7: function(arg0) {
            const ret = arg0.scrollHeight;
            return ret;
        },
        __wbg_scrollLeft_c7e73c4d493987dd: function(arg0) {
            const ret = arg0.scrollLeft;
            return ret;
        },
        __wbg_scrollTo_797242fbcc8a4338: function(arg0, arg1) {
            arg0.scrollTo(arg1);
        },
        __wbg_scrollTop_23cacc894823db89: function(arg0) {
            const ret = arg0.scrollTop;
            return ret;
        },
        __wbg_scrollWidth_df7cf2f91aa6ab32: function(arg0) {
            const ret = arg0.scrollWidth;
            return ret;
        },
        __wbg_selectAllChildren_cbf066e301355d8d: function() { return handleError(function (arg0, arg1) {
            arg0.selectAllChildren(arg1);
        }, arguments); },
        __wbg_select_6daf0a771fc1452a: function(arg0) {
            arg0.select();
        },
        __wbg_selectionEnd_4e30573dffea7048: function() { return handleError(function (arg0) {
            const ret = arg0.selectionEnd;
            return isLikeNone(ret) ? Number.MAX_SAFE_INTEGER : (ret) >>> 0;
        }, arguments); },
        __wbg_selectionStart_ad171e38a65c192d: function() { return handleError(function (arg0) {
            const ret = arg0.selectionStart;
            return isLikeNone(ret) ? Number.MAX_SAFE_INTEGER : (ret) >>> 0;
        }, arguments); },
        __wbg_sessionStorage_7bc148f64fb0d0b9: function() { return handleError(function (arg0) {
            const ret = arg0.sessionStorage;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        }, arguments); },
        __wbg_setAttribute_f75317b2b5cabfb4: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.setAttribute(getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4));
        }, arguments); },
        __wbg_setInterval_1da2f113c48389af: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.setInterval(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_setItem_cfa3cb31f271776a: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.setItem(getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4));
        }, arguments); },
        __wbg_setPointerCapture_49f83ce093912db8: function() { return handleError(function (arg0, arg1) {
            arg0.setPointerCapture(arg1);
        }, arguments); },
        __wbg_setProperty_3fe74e09d53acb0b: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.setProperty(getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4));
        }, arguments); },
        __wbg_setSelectionRange_b8e9440b4c74a17b: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.setSelectionRange(arg1 >>> 0, arg2 >>> 0);
        }, arguments); },
        __wbg_setTimeout_9ef22b48643bd7de: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.setTimeout(arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_set_2793479888329cb6: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = Reflect.set(arg0, arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_set_alt_7118c332adc3aba4: function(arg0, arg1, arg2) {
            arg0.alt = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_async_af6a500b0adf0bd9: function(arg0, arg1) {
            arg0.async = arg1 !== 0;
        },
        __wbg_set_attribute_filter_9f5cbfd8fd6a1bd1: function(arg0, arg1) {
            arg0.attributeFilter = arg1;
        },
        __wbg_set_attributes_8626122d66aa7f3d: function(arg0, arg1) {
            arg0.attributes = arg1 !== 0;
        },
        __wbg_set_autocomplete_21149dda296ec51c: function(arg0, arg1, arg2) {
            arg0.autocomplete = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_bcb0ec2400cfa22e: function() { return handleError(function (arg0, arg1, arg2, arg3, arg4) {
            arg0.set(getStringFromWasm0(arg1, arg2), getStringFromWasm0(arg3, arg4));
        }, arguments); },
        __wbg_set_behavior_162aafb93f17509a: function(arg0, arg1) {
            arg0.behavior = __wbindgen_enum_ScrollBehavior[arg1];
        },
        __wbg_set_body_36d695514d0e1984: function(arg0, arg1, arg2) {
            arg0.body = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_body_877d5251e78ca815: function(arg0, arg1) {
            arg0.body = arg1;
        },
        __wbg_set_body_opt_str_2a75760abaf17dc9: function(arg0, arg1, arg2) {
            arg0.body = arg1 === 0 ? undefined : getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_character_data_862869d46bd42855: function(arg0, arg1) {
            arg0.characterData = arg1 !== 0;
        },
        __wbg_set_checked_91ac4f7dd0263c1a: function(arg0, arg1) {
            arg0.checked = arg1 !== 0;
        },
        __wbg_set_child_list_44b3fe560ecc1acc: function(arg0, arg1) {
            arg0.childList = arg1 !== 0;
        },
        __wbg_set_className_fcd90345b3a090af: function(arg0, arg1, arg2) {
            arg0.className = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_cssText_8173aee29f6fd75f: function(arg0, arg1, arg2) {
            arg0.cssText = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_d2d33b52458e984a: function(arg0, arg1, arg2) {
            arg0[arg1 >>> 0] = arg2;
        },
        __wbg_set_detail_bf911f4f40441e17: function(arg0, arg1) {
            arg0.detail = arg1;
        },
        __wbg_set_disabled_260ae32932f58904: function(arg0, arg1) {
            arg0.disabled = arg1 !== 0;
        },
        __wbg_set_disabled_72b340a030a69b1c: function(arg0, arg1) {
            arg0.disabled = arg1 !== 0;
        },
        __wbg_set_headers_6d75a7df4eb22716: function(arg0, arg1) {
            arg0.headers = arg1;
        },
        __wbg_set_headers_headers_7347469fc32769b6: function(arg0, arg1) {
            arg0.headers = arg1;
        },
        __wbg_set_hidden_7efdf3958dc524e5: function(arg0, arg1) {
            arg0.hidden = arg1 !== 0;
        },
        __wbg_set_href_43ef5a88c2c5c339: function() { return handleError(function (arg0, arg1, arg2) {
            arg0.href = getStringFromWasm0(arg1, arg2);
        }, arguments); },
        __wbg_set_id_861bcd7afe9f86ad: function(arg0, arg1, arg2) {
            arg0.id = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_innerHTML_a9d3a267967b5117: function(arg0, arg1, arg2) {
            arg0.innerHTML = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_method_639e69af35614d36: function(arg0, arg1, arg2) {
            arg0.method = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_name_004a7800aa0bdc92: function(arg0, arg1, arg2) {
            arg0.name = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_nodeValue_7e9217115013d873: function(arg0, arg1, arg2) {
            arg0.nodeValue = arg1 === 0 ? undefined : getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_onclick_c687e2349cd9c317: function(arg0, arg1) {
            arg0.onclick = arg1;
        },
        __wbg_set_onerror_339f26d84d2bc688: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onerror_357687340e1d996a: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onerror_66d308e8eff5c769: function(arg0, arg1) {
            arg0.onerror = arg1;
        },
        __wbg_set_onload_41d00f0da207135a: function(arg0, arg1) {
            arg0.onload = arg1;
        },
        __wbg_set_onload_5ddf9ad234b8c847: function(arg0, arg1) {
            arg0.onload = arg1;
        },
        __wbg_set_onmessage_45059e68f5e382fa: function(arg0, arg1) {
            arg0.onmessage = arg1;
        },
        __wbg_set_outerHTML_9d9f00c086d9efcc: function(arg0, arg1, arg2) {
            arg0.outerHTML = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_placeholder_04fb2a3038906ebf: function(arg0, arg1, arg2) {
            arg0.placeholder = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_placeholder_48eeb8c94c54d1cd: function(arg0, arg1, arg2) {
            arg0.placeholder = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_prevent_scroll_1d8392770c4be456: function(arg0, arg1) {
            arg0.preventScroll = arg1 !== 0;
        },
        __wbg_set_scrollLeft_e19ceb8a71841d6f: function(arg0, arg1) {
            arg0.scrollLeft = arg1;
        },
        __wbg_set_scrollTop_a01ea28563affafe: function(arg0, arg1) {
            arg0.scrollTop = arg1;
        },
        __wbg_set_signal_0b2eee78907e5ba7: function(arg0, arg1) {
            arg0.signal = arg1;
        },
        __wbg_set_spellcheck_a361667355383d38: function(arg0, arg1) {
            arg0.spellcheck = arg1 !== 0;
        },
        __wbg_set_src_c093322ddc009d74: function(arg0, arg1, arg2) {
            arg0.src = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_src_da602cd25f3603f8: function(arg0, arg1, arg2) {
            arg0.src = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_subtree_f3522725b2adc9ee: function(arg0, arg1) {
            arg0.subtree = arg1 !== 0;
        },
        __wbg_set_tabIndex_38e2c0c2e76c66c5: function(arg0, arg1) {
            arg0.tabIndex = arg1;
        },
        __wbg_set_tag_32b68d2fbe663837: function(arg0, arg1, arg2) {
            arg0.tag = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_textContent_0177b2a6d9293c2c: function(arg0, arg1, arg2) {
            arg0.textContent = arg1 === 0 ? undefined : getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_title_006bc05a19c5efa8: function(arg0, arg1, arg2) {
            arg0.title = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_title_7c9f7c08b10ea16a: function(arg0, arg1, arg2) {
            arg0.title = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_top_f7599da231834d9f: function(arg0, arg1) {
            arg0.top = arg1;
        },
        __wbg_set_type_9f32b0fcce9b6bbd: function(arg0, arg1, arg2) {
            arg0.type = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_type_ba1a7233d52a78cc: function(arg0, arg1, arg2) {
            arg0.type = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_type_d519fc8d52d59333: function(arg0, arg1, arg2) {
            arg0.type = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_value_651c5a714f0a7b56: function(arg0, arg1, arg2) {
            arg0.value = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_value_cb7e77c93a95e491: function(arg0, arg1, arg2) {
            arg0.value = getStringFromWasm0(arg1, arg2);
        },
        __wbg_set_value_de138fbebedf43d3: function(arg0, arg1, arg2) {
            arg0.value = getStringFromWasm0(arg1, arg2);
        },
        __wbg_shiftKey_6a84be2563ae8a55: function(arg0) {
            const ret = arg0.shiftKey;
            return ret;
        },
        __wbg_shiftKey_a6ce93ef743d5834: function(arg0) {
            const ret = arg0.shiftKey;
            return ret;
        },
        __wbg_showModal_03450d22087f2f44: function() { return handleError(function (arg0) {
            arg0.showModal();
        }, arguments); },
        __wbg_showPopover_1b308c09909980fb: function() { return handleError(function (arg0) {
            arg0.showPopover();
        }, arguments); },
        __wbg_signal_fac908876f45725d: function(arg0) {
            const ret = arg0.signal;
            return ret;
        },
        __wbg_size_9d1084e29743663c: function(arg0) {
            const ret = arg0.size;
            return ret;
        },
        __wbg_src_3cbf2192e87749ed: function(arg0, arg1) {
            const ret = arg1.src;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_src_7a0be3a7bf7bbf4b: function(arg0, arg1) {
            const ret = arg1.src;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_static_accessor_GLOBAL_THIS_003ee833af9699fc: function() {
            const ret = typeof globalThis === 'undefined' ? undefined : globalThis;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_GLOBAL_e4293fb22cbe77da: function() {
            const ret = typeof global === 'undefined' ? undefined : global;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_SELF_53bb20457401453d: function() {
            const ret = typeof self === 'undefined' ? undefined : self;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_static_accessor_WINDOW_b5e0810bfecb7feb: function() {
            const ret = typeof window === 'undefined' ? undefined : window;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_status_cb85b6c8d1769fa1: function(arg0) {
            const ret = arg0.status;
            return ret;
        },
        __wbg_stopImmediatePropagation_25ea563dea9c329f: function(arg0) {
            arg0.stopImmediatePropagation();
        },
        __wbg_stopPropagation_e4181c041abda4c3: function(arg0) {
            arg0.stopPropagation();
        },
        __wbg_stringify_0a0fbf2ef722380a: function() { return handleError(function (arg0) {
            const ret = JSON.stringify(arg0);
            return ret;
        }, arguments); },
        __wbg_stringify_c1b3c9212c462409: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = JSON.stringify(arg0, arg1, arg2);
            return ret;
        }, arguments); },
        __wbg_style_1ac10a53c4cc6613: function(arg0) {
            const ret = arg0.style;
            return ret;
        },
        __wbg_style_f499e599ac70277f: function(arg0) {
            const ret = arg0.style;
            return ret;
        },
        __wbg_tagName_775bb05619a5c52f: function(arg0, arg1) {
            const ret = arg1.tagName;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_target_afe79b2955c583a9: function(arg0) {
            const ret = arg0.target;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_target_e5cd9c7aa87dd8df: function(arg0) {
            const ret = arg0.target;
            return isLikeNone(ret) ? 0 : addToExternrefTable0(ret);
        },
        __wbg_textContent_240d7f8264a6246e: function(arg0, arg1) {
            const ret = arg1.textContent;
            var ptr1 = isLikeNone(ret) ? 0 : passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            var len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_text_302c9b0fbcdc0030: function(arg0) {
            const ret = arg0.text();
            return ret;
        },
        __wbg_then_656f253a5dd7d8ea: function(arg0, arg1, arg2) {
            const ret = arg0.then(arg1, arg2);
            return ret;
        },
        __wbg_then_e3f7f2d365708be8: function(arg0, arg1) {
            const ret = arg0.then(arg1);
            return ret;
        },
        __wbg_toDateString_2261f86ebb323983: function(arg0) {
            const ret = arg0.toDateString();
            return ret;
        },
        __wbg_toISOString_51ebc75332aba76a: function(arg0) {
            const ret = arg0.toISOString();
            return ret;
        },
        __wbg_toLocaleDateString_a28e82885ff6f01a: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.toLocaleDateString(getStringFromWasm0(arg1, arg2), arg3);
            return ret;
        },
        __wbg_toLocaleString_9ddf0df037727843: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.toLocaleString(getStringFromWasm0(arg1, arg2), arg3);
            return ret;
        },
        __wbg_toLocaleTimeString_a55d7d7c2aa1411b: function(arg0, arg1, arg2, arg3) {
            const ret = arg0.toLocaleTimeString(getStringFromWasm0(arg1, arg2), arg3);
            return ret;
        },
        __wbg_toString_55ffdf586349746b: function(arg0) {
            const ret = arg0.toString();
            return ret;
        },
        __wbg_toggle_4ad9c24ed28f124e: function() { return handleError(function (arg0, arg1, arg2, arg3) {
            const ret = arg0.toggle(getStringFromWasm0(arg1, arg2), arg3 !== 0);
            return ret;
        }, arguments); },
        __wbg_toggle_e4d2384bd51f89f6: function() { return handleError(function (arg0, arg1, arg2) {
            const ret = arg0.toggle(getStringFromWasm0(arg1, arg2));
            return ret;
        }, arguments); },
        __wbg_top_2d45cda4e060d8bf: function(arg0) {
            const ret = arg0.top;
            return ret;
        },
        __wbg_transcript_new: function(arg0) {
            const ret = Transcript.__wrap(arg0);
            return ret;
        },
        __wbg_type_17ee7b925b1d2343: function(arg0, arg1) {
            const ret = arg1.type;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_type_5f9ceabba7ef7a1a: function(arg0, arg1) {
            const ret = arg1.type;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_type_c93f3ee8b7eb4f89: function(arg0, arg1) {
            const ret = arg1.type;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_types_9d342bd82d237873: function(arg0) {
            const ret = arg0.types;
            return ret;
        },
        __wbg_userAgent_a20b4771d027eeaa: function() { return handleError(function (arg0, arg1) {
            const ret = arg1.userAgent;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        }, arguments); },
        __wbg_value_17829e61bdaa1ac5: function(arg0, arg1) {
            const ret = arg1.value;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_value_df0a0e29a4d182fe: function(arg0, arg1) {
            const ret = arg1.value;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_value_f61036dc298faa36: function(arg0, arg1) {
            const ret = arg1.value;
            const ptr1 = passStringToWasm0(ret, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
            const len1 = WASM_VECTOR_LEN;
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 1, len1, true);
            getDataViewMemory0().setInt32((arg0 >>> 0) + 4 * 0, ptr1, true);
        },
        __wbg_width_d3c8d417d821d2fd: function(arg0) {
            const ret = arg0.width;
            return ret;
        },
        __wbg_width_f0c50165b347a598: function(arg0) {
            const ret = arg0.width;
            return ret;
        },
        __wbg_x_54f8bd10166cc1c9: function(arg0) {
            const ret = arg0.x;
            return ret;
        },
        __wbg_x_6fcc8dd1763bf550: function(arg0) {
            const ret = arg0.x;
            return ret;
        },
        __wbg_y_282b550c013a78d6: function(arg0) {
            const ret = arg0.y;
            return ret;
        },
        __wbg_y_992af3dea971dcce: function(arg0) {
            const ret = arg0.y;
            return ret;
        },
        __wbindgen_generic_0000000000000001: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref, Externref, Externref], shim_idx: 2134, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000002: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref, Externref], shim_idx: 2137, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000003: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref, Externref], shim_idx: 997, ret: Result(Externref), inner_ret: Some(Result(Externref)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_);
            return ret;
        },
        __wbindgen_generic_0000000000000004: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref], shim_idx: 2139, ret: Result(Externref), inner_ret: Some(Result(Externref)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_);
            return ret;
        },
        __wbindgen_generic_0000000000000005: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, Externref], shim_idx: 886, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000006: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref, NamedExternref("Function")], shim_idx: 886, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__436);
            return ret;
        },
        __wbindgen_generic_0000000000000007: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 2142, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000008: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000009: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [Externref], shim_idx: 2925, ret: Result(Unit), inner_ret: Some(Result(Unit)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsError___true_);
            return ret;
        },
        __wbindgen_generic_000000000000000a: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [F64], shim_idx: 2162, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64______true_);
            return ret;
        },
        __wbindgen_generic_000000000000000b: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Array<any>"), NamedExternref("MutationObserver")], shim_idx: 886, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__441);
            return ret;
        },
        __wbindgen_generic_000000000000000c: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Array<any>"), NamedExternref("ResizeObserver")], shim_idx: 886, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__442);
            return ret;
        },
        __wbindgen_generic_000000000000000d: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Array<any>")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__443);
            return ret;
        },
        __wbindgen_generic_000000000000000e: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("ClipboardEvent")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__444);
            return ret;
        },
        __wbindgen_generic_000000000000000f: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Event")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__445);
            return ret;
        },
        __wbindgen_generic_0000000000000010: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("Event")], shim_idx: 2159, ret: Result(Unit), inner_ret: Some(Result(Unit)) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___web_sys_91e5a28d583a96c___features__gen_Event__Event__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsValue___true_);
            return ret;
        },
        __wbindgen_generic_0000000000000011: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("KeyboardEvent")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__447);
            return ret;
        },
        __wbindgen_generic_0000000000000012: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("MessageEvent")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__448);
            return ret;
        },
        __wbindgen_generic_0000000000000013: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("MouseEvent")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__449);
            return ret;
        },
        __wbindgen_generic_0000000000000014: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [NamedExternref("StorageEvent")], shim_idx: 2144, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__450);
            return ret;
        },
        __wbindgen_generic_0000000000000015: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [String, Externref], shim_idx: 2152, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000016: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [String], shim_idx: 2150, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String______true_);
            return ret;
        },
        __wbindgen_generic_0000000000000017: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 2164, ret: Externref, inner_ret: Some(Externref) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true_);
            return ret;
        },
        __wbindgen_generic_0000000000000018: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 2164, ret: NamedExternref("Promise<any>"), inner_ret: Some(NamedExternref("Promise<any>")) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true__454);
            return ret;
        },
        __wbindgen_generic_0000000000000019: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 2167, ret: F64, inner_ret: Some(F64) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64__true_);
            return ret;
        },
        __wbindgen_generic_000000000000001a: function(arg0, arg1) {
            // Cast intrinsic for `Closure(Closure { owned: true, function: Function { arguments: [], shim_idx: 2169, ret: Unit, inner_ret: Some(Unit) }, mutable: true }) -> Externref`.
            const ret = makeMutClosure(arg0, arg1, wasm_bindgen_f9617aa86f621897___convert__closures_____invoke_______true_);
            return ret;
        },
        __wbindgen_generic_000000000000001b: function(arg0) {
            // Cast intrinsic for `F64 -> Externref`.
            const ret = arg0;
            return ret;
        },
        __wbindgen_generic_000000000000001c: function(arg0, arg1) {
            // Cast intrinsic for `Ref(String) -> Externref`.
            const ret = getStringFromWasm0(arg0, arg1);
            return ret;
        },
        __wbindgen_init_externref_table: function() {
            const table = wasm.__wbindgen_externrefs;
            table.set(0, undefined);
            table.set(1024, undefined);
            table.set(1025, null);
            table.set(1026, true);
            table.set(1027, false);
        },
    };
    return {
        __proto__: null,
        "./freehand_web_bg.js": import0,
    };
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke_______true_(arg0, arg1) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke_______true_(arg0, arg1);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1);
    return ret;
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true__454(arg0, arg1) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__true__454(arg0, arg1);
    return ret;
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64__true_(arg0, arg1) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64__true_(arg0, arg1);
    return ret;
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__443(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__443(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__444(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__444(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__445(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__445(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__447(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__447(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__448(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__448(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__449(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__449(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__450(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue______true__450(arg0, arg1, arg2);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1, arg2);
    return ret;
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsError___true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsError___true_(arg0, arg1, arg2);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___web_sys_91e5a28d583a96c___features__gen_Event__Event__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___web_sys_91e5a28d583a96c___features__gen_Event__Event__core_ed718c3d60ebd546___result__Result_____wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2);
    if (ret[1]) {
        throw takeFromExternrefTable0(ret[0]);
    }
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined_______true_(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined___js_sys_66ebe49101b57e0a___Function_fn_wasm_bindgen_f9617aa86f621897___JsValue_____wasm_bindgen_f9617aa86f621897___sys__Undefined_______true_(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__436(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__436(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__441(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__441(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__442(arg0, arg1, arg2, arg3) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true__442(arg0, arg1, arg2, arg3);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2, arg3) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2, arg3);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3, arg4) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3, arg4);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2, arg3, arg4) {
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__core_ed718c3d60ebd546___result__Result_wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue___true_(arg0, arg1, arg2, arg3, arg4);
    if (ret[2]) {
        throw takeFromExternrefTable0(ret[1]);
    }
    return takeFromExternrefTable0(ret[0]);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3, arg4, arg5) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue______true_(arg0, arg1, arg2, arg3, arg4, arg5);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String______true_(arg0, arg1, arg2) {
    const ptr0 = passStringToWasm0(arg2, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String______true_(arg0, arg1, ptr0, len0);
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1, arg2, arg3) {
    const ptr0 = passStringToWasm0(arg2, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
    const len0 = WASM_VECTOR_LEN;
    const ret = wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___alloc_508e33bd5656020b___string__String__wasm_bindgen_f9617aa86f621897___JsValue__wasm_bindgen_f9617aa86f621897___JsValue__true_(arg0, arg1, ptr0, len0, arg3);
    return ret;
}

function wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64______true_(arg0, arg1, arg2) {
    wasm.wasm_bindgen_f9617aa86f621897___convert__closures_____invoke___f64______true_(arg0, arg1, arg2);
}


const __wbindgen_enum_ScrollBehavior = ["auto", "instant", "smooth"];
const ComposerFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_composer_free(ptr, 1));
const FilesPanelFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_filespanel_free(ptr, 1));
const FinishStepFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_finishstep_free(ptr, 1));
const FlushStepFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_flushstep_free(ptr, 1));
const GitPanelFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_gitpanel_free(ptr, 1));
const ModelControlsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_modelcontrols_free(ptr, 1));
const OpenedFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_opened_free(ptr, 1));
const PageCommandsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_pagecommands_free(ptr, 1));
const PageEventsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_pageevents_free(ptr, 1));
const PagePresentationFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_pagepresentation_free(ptr, 1));
const PageTimelineFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_pagetimeline_free(ptr, 1));
const PanelsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_panels_free(ptr, 1));
const PenHandleFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_penhandle_free(ptr, 1));
const ProjectsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_projects_free(ptr, 1));
const SavedStateFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_savedstate_free(ptr, 1));
const SessionControllerFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_sessioncontroller_free(ptr, 1));
const SessionStreamFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_sessionstream_free(ptr, 1));
const SidebarFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_sidebar_free(ptr, 1));
const SkillsPanelFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_skillspanel_free(ptr, 1));
const SuggestionsFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_suggestions_free(ptr, 1));
const TerminalPanelFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_terminalpanel_free(ptr, 1));
const TerminalScreenFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_terminalscreen_free(ptr, 1));
const TimelineRailFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_timelinerail_free(ptr, 1));
const TranscriptFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_transcript_free(ptr, 1));
const WorkbenchNavFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_workbenchnav_free(ptr, 1));
const WorkbenchShellFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_workbenchshell_free(ptr, 1));

function addToExternrefTable0(obj) {
    const idx = wasm.__externref_table_alloc();
    wasm.__wbindgen_externrefs.set(idx, obj);
    return idx;
}

function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new Error(`expected instance of ${klass.name}`);
    }
}

const CLOSURE_DTORS = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(state => wasm.__wbindgen_destroy_closure(state.a, state.b));

function debugString(val) {
    switch (typeof val) {
        // primitive types
        case 'number':
        case 'boolean':
        case 'undefined':
        return `${val}`;
        case 'string':
        return JSON.stringify(val);
        case 'bigint':
        return `${val}n`;
        case 'symbol':
        return val.description !== undefined
            ? `Symbol(${val.description})`
            : 'Symbol';
        case 'function':
        return typeof val.name === 'string' && val.name !== ''
            ? `Function(${val.name})`
            : 'Function';
        case 'object': {
            if (val === null) {
                return 'null';
            }
            // objects
            if (Array.isArray(val)) {
                return '[' + Array.from(val, debugString).join(', ') + ']';
            }
            // errors
            if (val instanceof Error) {
                return `${val.name}: ${val.message}\n${val.stack}`;
            }

            const toStringOutput = toString.call(val);
            // Test for built-in
            const className = /\[object ([^\]]+)\]/.exec(toStringOutput)?.[1];

            // Failed to match the standard '[object ClassName]'
            if (className === undefined) {
                return toStringOutput;
            }
            if (className === 'Object') {
                // we're a user defined class or Object
                // JSON.stringify avoids problems with cycles, and is generally much
                // easier than looping through ownProperties of `val`.
                try {
                    return 'Object(' + JSON.stringify(val) + ')';
                } catch (_) {
                    return 'Object';
                }
            }
            // TODO we could test for more things here, like `Set`s and `Map`s.
            return className;
        }
        // Per MDN: 'This list of values is exhaustive.'
        // https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Operators/typeof#description
    }
}

function getArrayJsValueFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    const mem = getDataViewMemory0();
    const result = [];
    for (let i = ptr; i < ptr + 4 * len; i += 4) {
        result.push(wasm.__wbindgen_externrefs.get(mem.getUint32(i, true)));
    }
    wasm.__externref_drop_slice(ptr, len);
    return result;
}

function getArrayU32FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint32ArrayMemory0().subarray(ptr / 4, ptr / 4 + len);
}

function getArrayU8FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint8ArrayMemory0().subarray(ptr / 1, ptr / 1 + len);
}

let cachedDataViewMemory0 = null;
function getDataViewMemory0() {
    if (cachedDataViewMemory0 === null || cachedDataViewMemory0.buffer.detached === true || (cachedDataViewMemory0.buffer.detached === undefined && cachedDataViewMemory0.buffer !== wasm.memory.buffer)) {
        cachedDataViewMemory0 = new DataView(wasm.memory.buffer);
    }
    return cachedDataViewMemory0;
}

function getStringFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return decodeText(getUint8ArrayMemory0().subarray(ptr, ptr + len));
}

let cachedUint32ArrayMemory0 = null;
function getUint32ArrayMemory0() {
    if (cachedUint32ArrayMemory0 === null || cachedUint32ArrayMemory0.byteLength === 0) {
        cachedUint32ArrayMemory0 = new Uint32Array(wasm.memory.buffer);
    }
    return cachedUint32ArrayMemory0;
}

let cachedUint8ArrayMemory0 = null;
function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
        cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
}

function handleError(f, args) {
    try {
        return f.apply(this, args);
    } catch (e) {
        const idx = addToExternrefTable0(e);
        wasm.__wbindgen_exn_store(idx);
    }
}

function isLikeNone(x) {
    return x === undefined || x === null;
}

function makeMutClosure(arg0, arg1, f) {
    const state = { a: arg0, b: arg1, cnt: 1 };
    const real = (...args) => {

        // First up with a closure we increment the internal reference
        // count. This ensures that the Rust closure environment won't
        // be deallocated while we're invoking it.
        state.cnt++;
        const a = state.a;
        state.a = 0;
        try {
            return f(a, state.b, ...args);
        } finally {
            state.a = a;
            real._wbg_cb_unref();
        }
    };
    real._wbg_cb_unref = () => {
        if (--state.cnt === 0) {
            wasm.__wbindgen_destroy_closure(state.a, state.b);
            state.a = 0;
            CLOSURE_DTORS.unregister(state);
        }
    };
    CLOSURE_DTORS.register(real, state, state);
    return real;
}

function passArrayJsValueToWasm0(array, malloc) {
    const ptr = malloc(array.length * 4, 4) >>> 0;
    for (let i = 0; i < array.length; i++) {
        const add = addToExternrefTable0(array[i]);
        getDataViewMemory0().setUint32(ptr + 4 * i, add, true);
    }
    WASM_VECTOR_LEN = array.length;
    return ptr;
}

function passStringToWasm0(arg, malloc, realloc) {
    if (realloc === undefined) {
        const buf = cachedTextEncoder.encode(arg);
        const ptr = malloc(buf.length, 1) >>> 0;
        getUint8ArrayMemory0().subarray(ptr, ptr + buf.length).set(buf);
        WASM_VECTOR_LEN = buf.length;
        return ptr;
    }

    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;

    const mem = getUint8ArrayMemory0();

    let offset = 0;

    for (; offset < len; offset++) {
        const code = arg.charCodeAt(offset);
        if (code > 0x7F) break;
        mem[ptr + offset] = code;
    }
    if (offset !== len) {
        if (offset !== 0) {
            arg = arg.slice(offset);
        }
        ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
        const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
        const ret = cachedTextEncoder.encodeInto(arg, view);

        offset += ret.written;
        ptr = realloc(ptr, len, offset, 1) >>> 0;
    }

    WASM_VECTOR_LEN = offset;
    return ptr;
}

function takeFromExternrefTable0(idx) {
    const value = wasm.__wbindgen_externrefs.get(idx);
    wasm.__externref_table_dealloc(idx);
    return value;
}

let cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true });
cachedTextDecoder.decode();
const MAX_SAFARI_DECODE_BYTES = 2146435072;
let numBytesDecoded = 0;
function decodeText(bytes) {
    numBytesDecoded += bytes.length;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
        cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true });
        cachedTextDecoder.decode();
        numBytesDecoded = bytes.length;
    }
    return cachedTextDecoder.decode(bytes);
}

const cachedTextEncoder = new TextEncoder();

if (!('encodeInto' in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function (arg, view) {
        const buf = cachedTextEncoder.encode(arg);
        view.set(buf);
        return {
            read: arg.length,
            written: buf.length
        };
    };
}

let WASM_VECTOR_LEN = 0;

let wasmModule, wasmInstance, wasm;
function __wbg_finalize_init(instance, module) {
    wasmInstance = instance;
    wasm = instance.exports;
    wasmModule = module;
    cachedDataViewMemory0 = null;
    cachedUint32ArrayMemory0 = null;
    cachedUint8ArrayMemory0 = null;
    wasm.__wbindgen_start();
    return wasm;
}

async function __wbg_load(module, imports) {
    if (typeof Response === 'function' && module instanceof Response) {
        if (!module.ok) {
            throw new Error(`failed to fetch Wasm: ${module.status} ${module.statusText} fetching '${module.url}'`);
        }

        if (typeof WebAssembly.instantiateStreaming === 'function') {
            try {
                return await WebAssembly.instantiateStreaming(module, imports);
            } catch (e) {
                const validResponse = expectedResponseType(module.type);

                if (validResponse && module.headers.get('Content-Type') !== 'application/wasm') {
                    console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);

                } else { throw e; }
            }
        }

        const bytes = await module.arrayBuffer();
        return await WebAssembly.instantiate(bytes, imports);
    } else {
        const instance = await WebAssembly.instantiate(module, imports);

        if (instance instanceof WebAssembly.Instance) {
            return { instance, module };
        } else {
            return instance;
        }
    }

    function expectedResponseType(type) {
        switch (type) {
            case 'basic': case 'cors': case 'default': return true;
        }
        return false;
    }
}

function initSync(module) {
    if (wasm !== undefined) return wasm;


    if (module !== undefined) {
        if (Object.getPrototypeOf(module) === Object.prototype) {
            ({module} = module)
        } else {
            console.warn('using deprecated parameters for `initSync()`; pass a single object instead')
        }
    }

    const imports = __wbg_get_imports();
    if (!(module instanceof WebAssembly.Module)) {
        module = new WebAssembly.Module(module);
    }
    const instance = new WebAssembly.Instance(module, imports);
    return __wbg_finalize_init(instance, module);
}

let __wbg_init_promise;
async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;
    if (__wbg_init_promise === undefined) {
        __wbg_init_promise = __wbg_init_once(module_or_path);
        __wbg_init_promise.catch(() => { __wbg_init_promise = undefined; });
    }
    return __wbg_init_promise;
}

async function __wbg_init_once(module_or_path) {

    if (module_or_path !== undefined) {
        if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
            ({module_or_path} = module_or_path)
        } else {
            console.warn('using deprecated parameters for the initialization function; pass a single object instead')
        }
    }

    if (module_or_path === undefined) {
        module_or_path = new URL('freehand_web_bg.wasm', import.meta.url);
    }
    const imports = __wbg_get_imports();

    if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
        module_or_path = fetch(module_or_path);
    }

    const { instance, module } = await __wbg_load(await module_or_path, imports);

    return __wbg_finalize_init(instance, module);
}

export { initSync, __wbg_init as default };
