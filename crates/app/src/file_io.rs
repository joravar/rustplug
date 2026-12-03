//! Cross-platform async file picker and save dialogs via `rfd` (native Windows/Linux/macOS + browser WASM).

use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryPickKind {
    FirmwareFfwOrBtf,
    ReaderBtf,
    StockBtf,
    StockSsbBtf,
    WholeChipBackupBin,
    SstvPicture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextPickKind {
    ContactsCsv,
    WaypointsCsv,
    SatelliteCatalogJson,
    LibrarySitesFile,
}

pub enum FileDialogResult {
    ChirpOpened { file_name: String, text: String },
    CodeplugOpened { file_name: String, bytes: Vec<u8>, for_diff: bool },
    ZonePackOpened { file_name: String, text: String },
    BinaryOpened { kind: BinaryPickKind, file_name: String, bytes: Vec<u8> },
    TextOpened { kind: TextPickKind, file_name: String, text: String },
    Saved { message: String },
    SavedBackupGate { file_name: String },
    Error(String),
}

pub fn pick_chirp_csv(tx: mpsc::Sender<FileDialogResult>, ctx: egui::Context) {
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .add_filter("CHIRP / RepeaterBook CSV", &["csv", "txt"])
            .set_title("Import CHIRP CSV")
            .pick_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            let bytes = handle.read().await;
            match String::from_utf8(bytes) {
                Ok(text) => {
                    let _ = tx.send(FileDialogResult::ChirpOpened { file_name: name, text });
                }
                Err(e) => {
                    let _ = tx.send(FileDialogResult::Error(format!("{name}: invalid UTF-8 ({e})")));
                }
            }
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

pub fn pick_codeplug_file(for_diff: bool, tx: mpsc::Sender<FileDialogResult>, ctx: egui::Context) {
    let title = if for_diff {
        "Open Incoming .ferrite Codeplug to Compare"
    } else {
        "Open .ferrite Codeplug"
    };
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .add_filter("Ferrite Codeplug / Backup", &["ferrite", "zip", "json"])
            .set_title(title)
            .pick_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            let bytes = handle.read().await;
            let _ = tx.send(FileDialogResult::CodeplugOpened { file_name: name, bytes, for_diff });
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

pub fn pick_zone_pack(tx: mpsc::Sender<FileDialogResult>, ctx: egui::Context) {
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .add_filter("RustPlug Zone Pack", &["json"])
            .set_title("Import Zone Pack")
            .pick_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            let bytes = handle.read().await;
            match String::from_utf8(bytes) {
                Ok(text) => {
                    let _ = tx.send(FileDialogResult::ZonePackOpened { file_name: name, text });
                }
                Err(e) => {
                    let _ = tx.send(FileDialogResult::Error(format!("{name}: invalid UTF-8 ({e})")));
                }
            }
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

pub fn pick_binary_file(
    kind: BinaryPickKind,
    title: &'static str,
    filter_name: &'static str,
    exts: &'static [&'static str],
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .add_filter(filter_name, exts)
            .set_title(title)
            .pick_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            let bytes = handle.read().await;
            let _ = tx.send(FileDialogResult::BinaryOpened {
                kind,
                file_name: name,
                bytes,
            });
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

pub fn pick_text_file(
    kind: TextPickKind,
    title: &'static str,
    filter_name: &'static str,
    exts: &'static [&'static str],
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .add_filter(filter_name, exts)
            .set_title(title)
            .pick_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            let bytes = handle.read().await;
            match String::from_utf8(bytes) {
                Ok(text) => {
                    let _ = tx.send(FileDialogResult::TextOpened {
                        kind,
                        file_name: name,
                        text,
                    });
                }
                Err(e) => {
                    let _ = tx.send(FileDialogResult::Error(format!("{name}: invalid UTF-8 ({e})")));
                }
            }
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

pub fn save_text_file(
    suggested_name: String,
    filter_name: &'static str,
    ext: &'static str,
    content: String,
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    save_bytes_file(
        suggested_name,
        filter_name,
        ext,
        content.into_bytes(),
        tx,
        ctx,
    );
}

pub fn save_bytes_file(
    suggested_name: String,
    filter_name: &'static str,
    ext: &'static str,
    bytes: Vec<u8>,
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    save_bytes_file_inner(suggested_name, filter_name, ext, bytes, false, tx, ctx);
}

pub fn save_mandatory_backup_bin(
    suggested_name: String,
    bytes: Vec<u8>,
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    save_bytes_file_inner(
        suggested_name,
        "RT-950 Pro Whole-Chip Backup",
        "bin",
        bytes,
        true,
        tx,
        ctx,
    );
}

fn save_bytes_file_inner(
    suggested_name: String,
    filter_name: &'static str,
    ext: &'static str,
    bytes: Vec<u8>,
    is_backup_gate: bool,
    tx: mpsc::Sender<FileDialogResult>,
    ctx: egui::Context,
) {
    let fut = async move {
        let file = rfd::AsyncFileDialog::new()
            .set_file_name(&suggested_name)
            .add_filter(filter_name, &[ext])
            .set_title(format!("Save {filter_name}"))
            .save_file()
            .await;
        if let Some(handle) = file {
            let name = handle.file_name();
            match handle.write(&bytes).await {
                Ok(()) => {
                    if is_backup_gate {
                        let _ = tx.send(FileDialogResult::SavedBackupGate { file_name: name });
                    } else {
                        let _ = tx.send(FileDialogResult::Saved {
                            message: format!("Saved {name}"),
                        });
                    }
                }
                Err(e) => {
                    let _ = tx.send(FileDialogResult::Error(format!("Save failed: {e}")));
                }
            }
            ctx.request_repaint();
        }
    };
    spawn_dialog(fut);
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_dialog(fut: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("dialog runtime");
        rt.block_on(fut);
    });
}

#[cfg(target_arch = "wasm32")]
fn spawn_dialog(fut: impl std::future::Future<Output = ()> + 'static) {
    wasm_bindgen_futures::spawn_local(fut);
}
