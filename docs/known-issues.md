# Known Issues

## Browser drag-and-drop disappears after ~1 second and leaves Quicklime in `%TEMP%`

- **Symptom:** Dragging an image directly from a web browser window into Quicklime displays the image briefly (~1 second), after which the image vanishes and Quicklime remains pointed at the user's `%TEMP%` directory.
- **Root Cause:**
  1. Browsers implement Windows `CF_HDROP` drag-and-drop by writing a short-lived temporary file into `%TEMP%` for the drop target to read, then deleting that temporary file roughly 0.5–1 second after the drop completes.
  2. `WindowEvent::DroppedFile` in `src/app/mod.rs` routes dropped paths straight into `open_path`, which treats the `%TEMP%` file like any ordinary disk file: it opens `%TEMP%` as a `FolderSource` and starts a `FolderWatcher` (`ReadDirectoryChangesW`).
  3. When the browser deletes its temporary file, `FolderWatcher` fires `AppEvent::FolderWatchDirty`, triggering a debounced rescan (`handle_folder_rescanned`). Finding the active image missing, Quicklime either clears the viewport via `enter_empty_folder_state()` (remaining in `%TEMP%`) or jumps to another unrelated image sitting in `%TEMP%`.
  4. **Secondary race:** Because `open_path` scans the entire `%TEMP%` directory on a background worker before decoding the dropped file, a populated `%TEMP%` directory can delay reading long enough for the browser to delete the file before decode starts.
- **Possible Future Fix:** Detect drops originating from `%TEMP%` (or copy/snapshot dropped files immediately on drop when under the system temp directory) and open them into an in-memory `MemorySource` (similar to Clipboard paste) instead of mounting `%TEMP%` as a watched `FolderSource`.
