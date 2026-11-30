use crate::island::Island;
use crate::platform::WatermarkInputEvent;
use rune::tok::TextStyle;
use rune::{
    Color, Cursor, DragItem, DragOutcome, El, PopupItem, PopupMenu, TextEdit, Tx, col, el, icon,
    row, text,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    #[serde(default)]
    added_at: u64,
    #[serde(default)]
    pinned: bool,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Sort {
    #[default]
    Recent,
    Name,
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum CompressFormat {
    #[default]
    Auto,
    Png,
    Jpg,
    Webp,
}

impl CompressFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Png => "PNG",
            Self::Jpg => "JPG",
            Self::Webp => "WebP",
        }
    }
}

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum CompressQuality {
    Lossless,
    High,
    #[default]
    Standard,
    Compact,
}

impl CompressQuality {
    fn label(self) -> &'static str {
        match self {
            Self::Lossless => "无损",
            Self::High => "高清",
            Self::Standard => "标准",
            Self::Compact => "极小",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolPanel {
    Compress,
    Watermark,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Document {
    entries: Vec<Entry>,
    sort: Sort,
    remove_after_drag: bool,
    compress_format: CompressFormat,
    compress_quality: CompressQuality,
    watermark_text: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Current(Document),
    Legacy(Vec<Entry>),
}

#[derive(Default)]
pub struct Shelf {
    document: Document,
    selected: BTreeSet<PathBuf>,
    multi_select: bool,
    dragging: Vec<PathBuf>,
    hovered: Option<PathBuf>,
    menu_anchor: (f32, f32),
    panel: Option<ToolPanel>,
    watermark_edit: TextEdit,
    notice: Option<String>,
    error: Option<String>,
}

impl Shelf {
    pub fn add(&mut self, paths: &[PathBuf]) {
        self.reload();
        if self.error.is_some() {
            return;
        }
        for path in paths {
            if path.exists()
                && !self
                    .document
                    .entries
                    .iter()
                    .any(|entry| entry.path == *path)
            {
                self.document.entries.push(Entry {
                    path: path.clone(),
                    added_at: now(),
                    pinned: false,
                });
            }
        }
        self.selected = paths.iter().filter(|path| path.exists()).cloned().collect();
        persist(self);
    }

    pub fn reload(&mut self) {
        let fresh = load();
        if fresh.error.is_none() {
            self.document = fresh.document;
            self.selected.retain(|path| {
                self.document
                    .entries
                    .iter()
                    .any(|entry| entry.path == *path)
            });
        }
        self.error = fresh.error;
    }

    fn remove(&mut self, paths: &[PathBuf]) {
        self.reload();
        if self.error.is_some() {
            return;
        }
        self.document
            .entries
            .retain(|entry| !paths.contains(&entry.path));
        self.selected.retain(|path| !paths.contains(path));
        persist(self);
    }

    fn select(&mut self, path: &Path) {
        if self.multi_select {
            if !self.selected.remove(path) {
                self.selected.insert(path.to_path_buf());
            }
        } else {
            self.selected.clear();
            self.selected.insert(path.to_path_buf());
        }
    }

    fn ordered(&self) -> Vec<&Entry> {
        let mut entries: Vec<_> = self.document.entries.iter().collect();
        entries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| match self.document.sort {
                    Sort::Recent => b.added_at.cmp(&a.added_at),
                    Sort::Name => name(&a.path)
                        .to_lowercase()
                        .cmp(&name(&b.path).to_lowercase()),
                })
        });
        entries
    }

    fn drag_paths(&self, origin: Option<&Path>) -> Vec<PathBuf> {
        self.document
            .entries
            .iter()
            .filter(|entry| {
                entry.path.exists()
                    && match origin {
                        Some(path) if self.selected.contains(path) => {
                            self.selected.contains(&entry.path)
                        }
                        Some(path) => entry.path == path,
                        None => true,
                    }
            })
            .map(|entry| entry.path.clone())
            .collect()
    }

    pub fn keeps_open(&self) -> bool {
        self.panel.is_some()
    }

    pub fn watermark_panel_open(&self) -> bool {
        self.panel == Some(ToolPanel::Watermark)
    }

    pub fn current_watermark_input(&self) -> String {
        self.watermark_edit.text.clone()
    }

    pub fn blur(&mut self) {
        if self.panel == Some(ToolPanel::Watermark) {
            self.panel = None;
        }
    }

    pub fn handle_watermark_event(island: &mut Island, ev: WatermarkInputEvent, tx: &mut Tx) {
        match ev {
            WatermarkInputEvent::Changed(value) => {
                island.file_shelf.watermark_edit = TextEdit::new(&value);
            }
            WatermarkInputEvent::Submit(value) => {
                island.file_shelf.watermark_edit = TextEdit::new(&value);
                let paths: Vec<_> = island.file_shelf.selected.iter().cloned().collect();
                act(island, "save-and-watermark", &paths, tx);
            }
            WatermarkInputEvent::Cancel => {
                island.file_shelf.panel = None;
                tx.blur();
                island.field_left(tx);
            }
        }
    }

    fn finish_drag(&mut self, outcome: DragOutcome) {
        let paths = std::mem::take(&mut self.dragging);
        if self.document.remove_after_drag && outcome != DragOutcome::Cancelled {
            self.reload();
            if self.error.is_some() {
                return;
            }
            let removable: Vec<_> = paths
                .into_iter()
                .filter(|path| {
                    self.document
                        .entries
                        .iter()
                        .any(|entry| entry.path == *path && !entry.pinned)
                })
                .collect();
            self.remove(&removable);
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn storage() -> PathBuf {
    crate::home::app_dir().join("file-shelf.json")
}

fn persist(shelf: &mut Shelf) {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let bytes = serde_json::to_vec_pretty(&shelf.document)?;
        let path = storage();
        std::fs::create_dir_all(crate::home::app_dir())?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    })();
    shelf.error = result.err().map(|e| format!("保存失败，{e}"));
}

pub fn load() -> Shelf {
    let result = std::fs::read(storage());
    match result {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(stored) => {
                let document = match stored {
                    Stored::Current(document) => document,
                    Stored::Legacy(entries) => Document {
                        entries,
                        ..Default::default()
                    },
                };
                Shelf {
                    document,
                    ..Default::default()
                }
            }
            Err(e) => Shelf {
                error: Some(format!("读取失败，{e}")),
                ..Default::default()
            },
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Shelf::default(),
        Err(e) => Shelf {
            error: Some(format!("读取失败，{e}")),
            ..Default::default()
        },
    }
}

fn glyph(name: &str, size: f32, color: Color) -> El {
    match crate::icons::get(name, Path::new("")) {
        Some(shape) => icon(shape, size).color(color),
        None => el().size(size, size),
    }
}

pub fn tab_icon(island: &Island, selected: bool) -> El {
    let source = format!("app-file:{}", crate::home::app_dir().display());
    match island
        .images
        .as_ref()
        .and_then(|images| images.get(&source, Path::new(""), 16.0))
    {
        Some(image) => el()
            .size(16.0, 16.0)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
        None => glyph(
            "folder",
            16.0,
            island
                .theme
                .color(if selected { "accent" } else { "muted" }),
        ),
    }
}

fn drag_item(paths: Vec<PathBuf>) -> Option<DragItem> {
    if paths.is_empty() {
        return None;
    }
    Some(
        paths
            .into_iter()
            .fold(DragItem::new(), |item, path| item.file(path)),
    )
}

fn tile(island: &Island, entry: &Entry, width: f32) -> El {
    let shelf = &island.file_shelf;
    let path = entry.path.clone();
    let selected = shelf.selected.contains(&path);
    let exists = path.exists();
    let fg = island.theme.color("fg");
    let muted = island.theme.color("muted");
    let accent = island.theme.color("accent");
    let image_source = match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => path.to_string_lossy().into_owned(),
        _ => format!("app-file:{}", path.display()),
    };
    let picture = island
        .images
        .as_ref()
        .and_then(|images| images.get(&image_source, Path::new(""), 52.0));
    let picture = match picture {
        Some(image) => el()
            .size(52.0, 52.0)
            .radius(8.0)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
        None => glyph(if path.is_dir() { "folder" } else { "files" }, 42.0, muted),
    };
    let selection = path.clone();
    let opened = path.clone();
    let context = path.clone();
    let source = path.clone();
    let drag_source = path.clone();
    let hovered = path.clone();
    let mut card = col()
        .key(format!("shelf/tile/{}", path.display()))
        .w(width)
        .h(106.0)
        .padding(8.0)
        .label(name(&path))
        .gap(7.0)
        .items_center()
        .radius(13.0)
        .fill(if selected {
            accent.alpha(0.14)
        } else {
            Color::BLACK.alpha(0.0)
        })
        .border(
            1.0,
            if selected {
                accent.alpha(0.55)
            } else {
                Color::BLACK.alpha(0.0)
            },
        )
        .hover(island.theme.color("raised"))
        .cursor(Cursor::Grab)
        .opacity(if !exists {
            0.45
        } else if shelf.dragging.contains(&path) {
            0.35
        } else {
            1.0
        })
        .child(el().h(54.0).w_full().center().child(picture))
        .child(
            text(name(&path))
                .font(TextStyle::new(11.0, 500.0))
                .color(fg)
                .max_lines(2)
                .help_when_truncated(name(&path)),
        )
        .on_press(move |s: &mut Island| s.file_shelf.select(&selection))
        .on_double_press_tx(move |s: &mut Island, tx| {
            act(s, "open", std::slice::from_ref(&opened), tx)
        })
        .on_hover_change(move |s: &mut Island, entered, _| {
            if entered {
                s.file_shelf.hovered = Some(hovered.clone());
            } else if s.file_shelf.hovered.as_ref() == Some(&hovered) {
                s.file_shelf.hovered = None;
            }
        })
        .on_secondary_press(move |s: &mut Island, at, tx| {
            if !s.file_shelf.selected.contains(&context) {
                s.file_shelf.selected.clear();
                s.file_shelf.selected.insert(context.clone());
            }
            menu(s, (at.x, at.y), tx);
        })
        .drag_out(move |s: &Island| drag_item(s.file_shelf.drag_paths(Some(&source))))
        .on_drag_start(move |s: &mut Island, _| {
            s.file_shelf.dragging = s.file_shelf.drag_paths(Some(&drag_source));
            s.mod_dragging = true;
        })
        .on_drag_end(|s: &mut Island, outcome, _| {
            s.mod_dragging = false;
            s.file_shelf.finish_drag(outcome);
        });
    if entry.pinned {
        card = card.child(glyph("pin", 11.0, accent).pin(None, Some(5.0), Some(5.0), None));
    }
    card
}

fn action_button(island: &Island, key: &str, symbol: &str, label: &str) -> El {
    let fg = island.theme.color("fg");
    let mut button = row()
        .key(format!("shelf/action/{key}"))
        .h(28.0)
        .px(9.0)
        .gap(5.0)
        .items_center()
        .radius(9.0)
        .hover(island.theme.color("raised"))
        .cursor(Cursor::Pointer)
        .child(glyph(symbol, 13.0, fg));
    if !label.is_empty() {
        button = button.child(text(label).font(TextStyle::new(11.0, 500.0)).color(fg));
    }
    let accessible_label = match key {
        "add" => "添加文件或文件夹",
        "menu" => "文件操作与整理",
        _ => label,
    };
    button = button.label(accessible_label).help(accessible_label);
    if key == "menu" {
        button = button.on_pointer_move(|s: &mut Island, at| {
            s.file_shelf.menu_anchor = (at.x, at.y);
        });
    }
    let action = key.to_owned();
    button.on_press_tx(move |s: &mut Island, tx| {
        let paths: Vec<_> = s.file_shelf.selected.iter().cloned().collect();
        act(s, &action, &paths, tx);
    })
}

fn footer(island: &Island) -> El {
    let shelf = &island.file_shelf;
    let paths = shelf.drag_paths(None);
    let mut info = col().grow(1.0).gap(3.0);
    let fg = island.theme.color("fg");
    let muted = island.theme.color("muted");
    if shelf.selected.len() == 1 {
        let path = shelf.selected.first().unwrap();
        let detail = match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => "文件夹".to_owned(),
            Ok(metadata) => file_size(metadata.len()),
            Err(_) => "文件已移动或删除".to_owned(),
        };
        let added = shelf
            .document
            .entries
            .iter()
            .find(|entry| entry.path == *path)
            .map_or(0, |entry| entry.added_at);
        let detail = if added > 0 {
            format!("{detail} · {}", age(added))
        } else {
            detail
        };
        info = info
            .child(
                text(name(path))
                    .font(TextStyle::new(11.0, 500.0))
                    .color(fg)
                    .truncate(),
            )
            .child(text(detail).font(TextStyle::new(10.0, 400.0)).color(muted));
    } else {
        let label = if shelf.selected.is_empty() {
            format!("{} 个文件", shelf.document.entries.len())
        } else {
            format!("已选 {} 项", shelf.selected.len())
        };
        info = info.child(text(label).font(TextStyle::new(11.0, 500.0)).color(muted));
    }
    let mut bar = row().w_full().h(38.0).gap(5.0).items_center().child(info);
    let selected_vec: Vec<_> = shelf.selected.iter().cloned().collect();
    let has_image = selected_vec.iter().any(|p| p.exists() && is_image(p));
    if shelf.selected.len() == 1 && shelf.selected.first().is_some_and(|path| path.exists()) {
        bar = bar.child(action_button(island, "preview", "eye", "预览"));
    }
    if has_image {
        bar = bar
            .child(action_button(
                island,
                "image-compress",
                "arrow-down-to-line",
                "压图",
            ))
            .child(action_button(island, "watermark", "sparkle", "水印"))
            .child(action_button(island, "watermark-settings", "pencil", ""));
    }
    if !shelf.selected.is_empty() {
        bar = bar.child(action_button(island, "remove", "xmark", "移出"));
    }
    let count = paths.len();
    let label = format!("拖走全部 {count}");
    if count > 0 {
        bar = bar.child(
            row()
                .key("shelf/drag-all")
                .h(28.0)
                .px(10.0)
                .gap(6.0)
                .items_center()
                .radius(9.0)
                .fill(island.theme.color("surface"))
                .hover(island.theme.color("raised"))
                .cursor(Cursor::Grab)
                .child(glyph("files", 13.0, fg))
                .child(text(label).font(TextStyle::new(11.0, 500.0)).color(fg))
                .drag_out(|s: &Island| drag_item(s.file_shelf.drag_paths(None)))
                .on_drag_start(|s: &mut Island, _| {
                    s.file_shelf.dragging = s.file_shelf.drag_paths(None);
                    s.mod_dragging = true;
                })
                .on_drag_end(|s: &mut Island, outcome, _| {
                    s.mod_dragging = false;
                    s.file_shelf.finish_drag(outcome);
                }),
        );
    }
    bar.child(action_button(
        island,
        "multi-select",
        "check",
        if shelf.multi_select {
            "完成"
        } else {
            "多选"
        },
    ))
    .child(action_button(island, "add", "plus", ""))
    .child(action_button(island, "menu", "ellipsis", ""))
}

pub fn island_view(island: &Island, width: f32) -> El {
    let shelf = &island.file_shelf;
    let entries = shelf.ordered();
    let width = width.max(250.0);
    let columns = ((width + 10.0) / 100.0).floor().max(1.0) as usize;
    let tile_width = (width - (columns - 1) as f32 * 10.0) / columns as f32;
    let mut grid = col().w_full().gap(8.0);
    for chunk in entries.chunks(columns) {
        let mut line = row().w_full().gap(10.0);
        for entry in chunk {
            line = line.child(tile(island, entry, tile_width));
        }
        grid = grid.child(line);
    }
    if entries.is_empty() {
        grid = grid.child(
            col()
                .w_full()
                .h(118.0)
                .center()
                .gap(9.0)
                .child(glyph(
                    "arrow-down-to-line",
                    26.0,
                    island.theme.color("muted"),
                ))
                .child(
                    text(if island.file_drop_hover {
                        "松手，放进暂存"
                    } else {
                        "拖入文件，随时取用"
                    })
                    .font(TextStyle::new(12.0, 400.0))
                    .color(island.theme.color("muted")),
                ),
        );
    }
    let rows = entries.len().div_ceil(columns).clamp(1, 2);
    let height = rows as f32 * 114.0 + 8.0;
    let mut page = col()
        .key("file-shelf/page")
        .w_full()
        .gap(6.0)
        .child(
            col()
                .key("file-shelf/list")
                .w_full()
                .h(height)
                .radius(15.0)
                .border(
                    1.0,
                    if island.file_drop_hover {
                        island.theme.color("accent").alpha(0.6)
                    } else {
                        Color::BLACK.alpha(0.0)
                    },
                )
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(grid.key("file-shelf/list#content")),
        )
        .child(footer(island));
    if let Some(panel_el) = tool_panel_view(island) {
        page = page.child(panel_el);
    }
    if let Some(notice) = &shelf.notice {
        page = page.child(
            text(notice.clone())
                .font(TextStyle::new(11.0, 500.0))
                .color(island.theme.color("green")),
        );
    }
    if let Some(error) = &shelf.error {
        page = page.child(
            text(error.clone())
                .font(TextStyle::new(11.0, 400.0))
                .color(island.theme.color("red")),
        );
    }
    page
}

fn chip_pill(
    island: &Island,
    key: &str,
    label_text: &str,
    active: bool,
    on_click: fn(&mut Island),
) -> El {
    let fg = if active {
        Color::WHITE
    } else {
        island.theme.color("muted")
    };
    let bg = if active {
        island.theme.color("accent")
    } else {
        island.theme.color("raised")
    };
    row()
        .key(key)
        .h(22.0)
        .px(7.0)
        .items_center()
        .radius(6.5)
        .fill(bg)
        .cursor(Cursor::Pointer)
        .child(text(label_text).font(TextStyle::new(10.5, 500.0)).color(fg))
        .on_press(on_click)
}

fn tool_panel_view(island: &Island) -> Option<El> {
    let shelf = &island.file_shelf;
    let fg = island.theme.color("fg");
    let muted = island.theme.color("muted");
    let accent = island.theme.color("accent");
    let surface = island.theme.color("surface");
    let raised = island.theme.color("raised");

    match shelf.panel? {
        ToolPanel::Compress => {
            let fmt = shelf.document.compress_format;
            let qual = shelf.document.compress_quality;
            let formats = row()
                .gap(4.0)
                .items_center()
                .child(text("格式").font(TextStyle::new(10.5, 500.0)).color(muted))
                .child(chip_pill(
                    island,
                    "shelf/fmt/auto",
                    "自动",
                    fmt == CompressFormat::Auto,
                    |s| {
                        s.file_shelf.set_compress_format(CompressFormat::Auto);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/fmt/png",
                    "PNG",
                    fmt == CompressFormat::Png,
                    |s| {
                        s.file_shelf.set_compress_format(CompressFormat::Png);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/fmt/jpg",
                    "JPG",
                    fmt == CompressFormat::Jpg,
                    |s| {
                        s.file_shelf.set_compress_format(CompressFormat::Jpg);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/fmt/webp",
                    "WebP",
                    fmt == CompressFormat::Webp,
                    |s| {
                        s.file_shelf.set_compress_format(CompressFormat::Webp);
                    },
                ));

            let qualities = row()
                .gap(4.0)
                .items_center()
                .child(text("画质").font(TextStyle::new(10.5, 500.0)).color(muted))
                .child(chip_pill(
                    island,
                    "shelf/q/lossless",
                    "无损",
                    qual == CompressQuality::Lossless,
                    |s| {
                        s.file_shelf.set_compress_quality(CompressQuality::Lossless);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/q/high",
                    "高清",
                    qual == CompressQuality::High,
                    |s| {
                        s.file_shelf.set_compress_quality(CompressQuality::High);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/q/standard",
                    "标准",
                    qual == CompressQuality::Standard,
                    |s| {
                        s.file_shelf.set_compress_quality(CompressQuality::Standard);
                    },
                ))
                .child(chip_pill(
                    island,
                    "shelf/q/compact",
                    "极小",
                    qual == CompressQuality::Compact,
                    |s| {
                        s.file_shelf.set_compress_quality(CompressQuality::Compact);
                    },
                ));

            let run_btn = row()
                .key("shelf/compress/run")
                .h(24.0)
                .px(9.0)
                .items_center()
                .radius(7.0)
                .fill(accent)
                .cursor(Cursor::Pointer)
                .child(text("开始压缩").font(TextStyle::new(10.5, 600.0)).color(Color::WHITE))
                .on_press_tx(|s: &mut Island, tx| {
                    let paths: Vec<_> = s.file_shelf.selected.iter().cloned().collect();
                    act(s, "run-image-compress", &paths, tx);
                });

            let close_btn = row()
                .key("shelf/panel/close")
                .size(22.0, 22.0)
                .center()
                .radius(6.0)
                .hover(raised)
                .cursor(Cursor::Pointer)
                .child(glyph("x", 11.0, muted))
                .on_press(|s: &mut Island| {
                    s.file_shelf.panel = None;
                });

            Some(
                col()
                    .key("shelf/panel/compress")
                    .w_full()
                    .gap(6.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(10.0)
                    .fill(surface)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.0)
                            .child(formats)
                            .child(el().grow(1.0))
                            .child(run_btn)
                            .child(close_btn),
                    )
                    .child(qualities),
            )
        }
        ToolPanel::Watermark => {
            // Native AppKit NSTextField is positioned over `shelf/watermark-input` so macOS
            // Chinese/Pinyin IME works inside the non-activating overlay panel.
            let input_slot = el()
                .key("shelf/watermark-input")
                .grow(1.0)
                .h(26.0)
                .radius(7.0)
                .fill(raised)
                .border(1.0, accent.alpha(0.55))
                .cursor(Cursor::Text)
                .on_press(|s: &mut Island| {
                    if let Some(win) = s.window_number {
                        crate::platform::focus_watermark_field(win);
                    }
                });

            let save_btn = row()
                .key("shelf/wm/save")
                .h(26.0)
                .px(8.0)
                .items_center()
                .radius(7.0)
                .fill(raised)
                .cursor(Cursor::Pointer)
                .child(text("保存").font(TextStyle::new(10.5, 500.0)).color(fg))
                .on_press_tx(|s: &mut Island, tx| {
                    act(s, "save-watermark", &[], tx);
                });

            let apply_btn = row()
                .key("shelf/wm/apply")
                .h(26.0)
                .px(9.0)
                .items_center()
                .radius(7.0)
                .fill(accent)
                .cursor(Cursor::Pointer)
                .child(text("立即加水印").font(TextStyle::new(10.5, 600.0)).color(Color::WHITE))
                .on_press_tx(|s: &mut Island, tx| {
                    let paths: Vec<_> = s.file_shelf.selected.iter().cloned().collect();
                    act(s, "save-and-watermark", &paths, tx);
                });

            let close_btn = row()
                .key("shelf/panel/close")
                .size(22.0, 22.0)
                .center()
                .radius(6.0)
                .hover(raised)
                .cursor(Cursor::Pointer)
                .child(glyph("x", 11.0, muted))
                .on_press_tx(|s: &mut Island, tx| {
                    s.file_shelf.panel = None;
                    tx.blur();
                    s.field_left(tx);
                });

            Some(
                row()
                    .key("shelf/panel/watermark")
                    .w_full()
                    .gap(6.0)
                    .px(10.0)
                    .py(7.0)
                    .radius(10.0)
                    .fill(surface)
                    .items_center()
                    .child(text("水印").font(TextStyle::new(10.5, 500.0)).color(muted))
                    .child(input_slot)
                    .child(save_btn)
                    .child(apply_btn)
                    .child(close_btn),
            )
        }
    }
}

fn file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} 字节")
    } else if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn age(added: u64) -> String {
    let elapsed = now().saturating_sub(added);
    match elapsed {
        0..60 => "刚刚加入".into(),
        60..3600 => format!("{} 分钟前加入", elapsed / 60),
        3600..86400 => format!("{} 小时前加入", elapsed / 3600),
        _ => format!("{} 天前加入", elapsed / 86400),
    }
}

pub fn context_menu(island: &mut Island, at: (f32, f32), tx: &mut Tx) {
    if let Some(path) = island.file_shelf.hovered.clone() {
        if !island.file_shelf.selected.contains(&path) {
            island.file_shelf.selected.clear();
            island.file_shelf.selected.insert(path);
        }
    }
    menu(island, at, tx);
}

fn menu(island: &mut Island, at: (f32, f32), tx: &mut Tx) {
    island.context_menu_open = true;
    let shelf = &island.file_shelf;
    let paths: Vec<_> = shelf.selected.iter().cloned().collect();
    let single = paths.len() == 1;
    let available = single && paths[0].exists();
    let pinned = single
        && shelf
            .document
            .entries
            .iter()
            .any(|entry| entry.path == paths[0] && entry.pinned);
    let all_exist = !paths.is_empty() && paths.iter().all(|path| path.exists());
    let has_image = paths.iter().any(|path| path.exists() && is_image(path));
    let menu = PopupMenu::new()
        .item(
            PopupItem::new("open", "打开")
                .enabled(available)
                .symbol("arrow.up.forward.square"),
        )
        .item(
            PopupItem::new("preview", "快速预览")
                .enabled(available)
                .symbol("eye"),
        )
        .item(
            PopupItem::new("reveal", "在 Finder 中显示")
                .enabled(available)
                .symbol("folder"),
        )
        .item(
            PopupItem::new("airdrop", "隔空投送")
                .enabled(all_exist)
                .symbol("airdrop"),
        )
        .item(
            PopupItem::new("share", "分享…")
                .enabled(all_exist)
                .symbol("square.and.arrow.up"),
        )
        .item(
            PopupItem::new("copy-files", "拷贝文件")
                .enabled(all_exist)
                .symbol("doc.on.doc"),
        )
        .item(
            PopupItem::new("image-compress", "图片压缩（可选格式/画质）…")
                .enabled(has_image)
                .symbol("arrow.down.circle"),
        )
        .item(
            PopupItem::new("run-image-compress", "按当前设置快速压缩")
                .enabled(has_image)
                .symbol("bolt"),
        )
        .item(
            PopupItem::new("watermark", "一键打水印")
                .enabled(has_image)
                .symbol("wand.and.stars"),
        )
        .item(PopupItem::new("watermark-settings", "自定义水印文案…").symbol("pencil"))
        .item(
            PopupItem::new("compress", "打包为 ZIP")
                .enabled(all_exist)
                .symbol("document.zip"),
        )
        .item(
            PopupItem::new("copy-path", "复制路径")
                .enabled(!paths.is_empty())
                .symbol("doc.on.doc"),
        )
        .separator()
        .item(
            PopupItem::new("pin", if pinned { "取消置顶" } else { "置顶" })
                .enabled(single)
                .checked(pinned)
                .symbol("pin"),
        )
        .item(
            PopupItem::new("remove", "移出暂存")
                .enabled(!paths.is_empty())
                .symbol("minus.circle"),
        )
        .item(
            PopupItem::new("trash", "删除原文件 (移至废纸篓)")
                .enabled(all_exist)
                .symbol("trash"),
        )
        .separator()
        .item(PopupItem::new("select-all", "全选").enabled(!shelf.document.entries.is_empty()))
        .item(PopupItem::new("multi-select", "多选模式").checked(shelf.multi_select))
        .item(
            PopupItem::new("sort-recent", "按加入时间排序")
                .checked(shelf.document.sort == Sort::Recent),
        )
        .item(PopupItem::new("sort-name", "按名称排序").checked(shelf.document.sort == Sort::Name))
        .item(
            PopupItem::new("remove-after-drag", "拖出成功后移除未置顶项")
                .checked(shelf.document.remove_after_drag),
        )
        .separator()
        .item(PopupItem::new("clean-missing", "清理失效条目"))
        .item(PopupItem::new("clear", "清空未置顶项"));
    tx.popup_menu(menu, at, move |s: &mut Island, picked, tx| {
        s.context_menu_open = false;
        if let Some(action) = picked {
            s.keep_open_for(Duration::from_secs(3));
            act(s, action, &paths, tx);
        }
    });
}

fn act(island: &mut Island, action: &str, paths: &[PathBuf], tx: &mut Tx) {
    island.file_shelf.notice = None;
    island.file_shelf.error = None;
    let first = paths
        .first()
        .map(|path| path.to_string_lossy().into_owned());
    let result = match action {
        "open" => first.map(nook_core::files::open_file),
        "preview" => first.map(|path| nook_core::files::quick_look(&path)),
        "reveal" => first.map(|path| nook_core::files::reveal(&path)),
        "airdrop" => Some(native_file_action("airdrop", paths)),
        "share" => Some(native_file_action("share", paths)),
        "copy-files" => Some(native_file_action("copy", paths)),
        "image-compress" => {
            island.file_shelf.panel = if island.file_shelf.panel == Some(ToolPanel::Compress) {
                None
            } else {
                Some(ToolPanel::Compress)
            };
            None
        }
        "run-image-compress" => {
            let fmt = island.file_shelf.document.compress_format;
            let qual = island.file_shelf.document.compress_quality;
            match compress_images(paths, fmt, qual) {
                Ok((outputs, before, after)) => {
                    island.file_shelf.panel = None;
                    island.file_shelf.add(&outputs);
                    let tag = format!("{} · {}", fmt.label(), qual.label());
                    island.file_shelf.notice = Some(if outputs.len() == 1 {
                        format!("已压缩 ({tag})：{} → {}", file_size(before), file_size(after))
                    } else {
                        format!(
                            "已压缩 {} 张 ({tag})：{} → {}",
                            outputs.len(),
                            file_size(before),
                            file_size(after)
                        )
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            }
        }
        "watermark" => {
            let custom = island
                .file_shelf
                .effective_watermark(&island.layout.island.watermark_text);
            match watermark_images(paths, &custom) {
                Ok(outputs) => {
                    island.file_shelf.add(&outputs);
                    island.file_shelf.notice = Some(if outputs.len() == 1 {
                        format!("已加水印：{}", name(&outputs[0]))
                    } else {
                        format!("已加水印 {} 张图片", outputs.len())
                    });
                    None
                }
                Err(e) => Some(Err(e)),
            }
        }
        "watermark-settings" => {
            let cur = island
                .file_shelf
                .effective_watermark(&island.layout.island.watermark_text);
            island.file_shelf.watermark_edit = TextEdit::new(&cur);
            island.file_shelf.panel = Some(ToolPanel::Watermark);
            if let Some(win) = island.window_number {
                crate::platform::focus_watermark_field(win);
            }
            None
        }
        "save-watermark" | "save-and-watermark" => {
            let text_val = island.file_shelf.watermark_edit.text.trim().to_owned();
            island.file_shelf.set_watermark_text(text_val.clone());
            island.layout.island.watermark_text = text_val.clone();
            let _ = crate::home::patch_layout(&serde_json::json!({
                "island": { "watermarkText": text_val }
            }));
            island.file_shelf.panel = None;
            tx.blur();
            island.field_left(tx);
            if action == "save-and-watermark" {
                match watermark_images(paths, &text_val) {
                    Ok(outputs) => {
                        island.file_shelf.add(&outputs);
                        island.file_shelf.notice = Some(if outputs.len() == 1 {
                            format!("已加水印：{}", name(&outputs[0]))
                        } else {
                            format!("已加水印 {} 张图片", outputs.len())
                        });
                        None
                    }
                    Err(e) => Some(Err(e)),
                }
            } else {
                island.file_shelf.notice = Some(if text_val.is_empty() {
                    "水印文案已恢复默认（带当天日期）".into()
                } else {
                    format!("水印文案已保存：{text_val}")
                });
                None
            }
        }
        "compress" => match compress(paths) {
            Ok(output) => {
                island.file_shelf.add(std::slice::from_ref(&output));
                island.file_shelf.notice = Some(format!("已打包：{}", name(&output)));
                None
            }
            Err(e) => Some(Err(e)),
        },
        "copy-path" => {
            tx.copy(
                paths
                    .iter()
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            None
        }
        "menu" => {
            menu(island, island.file_shelf.menu_anchor, tx);
            None
        }
        "add" => {
            if let Some(add) = &island.add_shelf_files {
                add();
            }
            None
        }
        "remove" => {
            island.file_shelf.remove(paths);
            None
        }
        "trash" => {
            let mut trashed = Vec::new();
            let mut err = None;
            for path in paths {
                if !path.exists() {
                    continue;
                }
                match trash_file(path) {
                    Ok(_) => trashed.push(path.clone()),
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            }
            if !trashed.is_empty() {
                island.file_shelf.remove(&trashed);
                island.file_shelf.notice = Some(if trashed.len() == 1 {
                    format!("已移至废纸篓：{}", name(&trashed[0]))
                } else {
                    format!("已将 {} 个项目移至废纸篓", trashed.len())
                });
            }
            err.map(Err)
        }
        "select-all" => {
            island.file_shelf.selected = island
                .file_shelf
                .document
                .entries
                .iter()
                .map(|entry| entry.path.clone())
                .collect();
            island.file_shelf.multi_select = true;
            None
        }
        "multi-select" => {
            island.file_shelf.multi_select = !island.file_shelf.multi_select;
            None
        }
        "pin" => {
            island.file_shelf.reload();
            if island.file_shelf.error.is_some() {
                return;
            }
            if let Some(entry) = island
                .file_shelf
                .document
                .entries
                .iter_mut()
                .find(|entry| paths.contains(&entry.path))
            {
                entry.pinned = !entry.pinned;
                persist(&mut island.file_shelf);
            }
            None
        }
        "sort-name" | "sort-recent" | "remove-after-drag" => {
            island.file_shelf.reload();
            if island.file_shelf.error.is_none() {
                match action {
                    "sort-name" => island.file_shelf.document.sort = Sort::Name,
                    "sort-recent" => island.file_shelf.document.sort = Sort::Recent,
                    _ => {
                        island.file_shelf.document.remove_after_drag =
                            !island.file_shelf.document.remove_after_drag
                    }
                }
                persist(&mut island.file_shelf);
            }
            None
        }
        "clean-missing" | "clear" => {
            island.file_shelf.reload();
            let removed: Vec<_> = island
                .file_shelf
                .document
                .entries
                .iter()
                .filter(|entry| {
                    if action == "clear" {
                        !entry.pinned
                    } else {
                        !entry.path.exists()
                    }
                })
                .map(|entry| entry.path.clone())
                .collect();
            island.file_shelf.remove(&removed);
            None
        }
        _ => None,
    };
    if let Some(Err(error)) = result {
        island.file_shelf.error = Some(error);
    }
}

fn is_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "heic" | "heif" | "bmp" | "tif" | "tiff" | "gif"
    )
}

fn unique_output_path(dir: &Path, stem: &str, suffix_tag: &str, ext: &str) -> PathBuf {
    let mut out = dir.join(format!("{stem}{suffix_tag}.{ext}"));
    let mut index = 2usize;
    while out.exists() {
        out = dir.join(format!("{stem}{suffix_tag}_{index}.{ext}"));
        index += 1;
    }
    out
}

fn load_image(path: &Path) -> Result<image::DynamicImage, String> {
    match image::open(path) {
        Ok(img) => Ok(img),
        Err(orig_err) => {
            #[cfg(target_os = "macos")]
            {
                let tmp = std::env::temp_dir().join(format!(
                    "opennook-decode-{}-{}.png",
                    std::process::id(),
                    now()
                ));
                let ok = std::process::Command::new("/usr/bin/sips")
                    .args(["-s", "format", "png"])
                    .arg(path)
                    .arg("--out")
                    .arg(&tmp)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                let res = if ok {
                    image::open(&tmp).map_err(|e| e.to_string())
                } else {
                    Err(orig_err.to_string())
                };
                let _ = std::fs::remove_file(&tmp);
                res
            }
            #[cfg(not(target_os = "macos"))]
            Err(orig_err.to_string())
        }
    }
}

fn flatten_on_white(img: &image::DynamicImage) -> image::RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let alpha = a as u16;
        let inv = 255 - alpha;
        let mr = ((r as u16 * alpha + 255 * inv) / 255) as u8;
        let mg = ((g as u16 * alpha + 255 * inv) / 255) as u8;
        let mb = ((b as u16 * alpha + 255 * inv) / 255) as u8;
        out.put_pixel(x, y, image::Rgb([mr, mg, mb]));
    }
    out
}

fn encode_jpeg(rgb: &image::RgbImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(rgb).map_err(|e| e.to_string())?;
    Ok(buf)
}

impl Shelf {
    fn set_compress_format(&mut self, fmt: CompressFormat) {
        self.document.compress_format = fmt;
        persist(self);
    }

    fn set_compress_quality(&mut self, quality: CompressQuality) {
        self.document.compress_quality = quality;
        persist(self);
    }

    fn set_watermark_text(&mut self, val: String) {
        self.document.watermark_text = val;
        persist(self);
    }

    fn effective_watermark(&self, fallback: &str) -> String {
        if !self.document.watermark_text.trim().is_empty() {
            self.document.watermark_text.clone()
        } else {
            fallback.to_owned()
        }
    }
}

fn has_transparent_pixels(img: &image::DynamicImage) -> bool {
    img.to_rgba8().pixels().any(|px| px.0[3] < 255)
}

fn quantize_channel_step(img: &image::RgbaImage, rgb_step: u8, alpha_step: u8) -> image::RgbaImage {
    let mut out = img.clone();
    let rs = rgb_step.max(1) as u16;
    let al = alpha_step.max(1) as u16;
    for px in out.pixels_mut() {
        for c in 0..3 {
            let v = px.0[c] as u16;
            px.0[c] = (((v + rs / 2) / rs) * rs).min(255) as u8;
        }
        let a = px.0[3] as u16;
        if a > 0 && a < 255 {
            px.0[3] = (((a + al / 2) / al) * al).min(255) as u8;
        }
    }
    out
}

fn resize_if_larger(img: &image::DynamicImage, max_edge: u32) -> image::DynamicImage {
    let cur = img.width().max(img.height());
    if cur > max_edge {
        let scale = max_edge as f32 / cur as f32;
        let nw = (img.width() as f32 * scale).round().max(1.0) as u32;
        let nh = (img.height() as f32 * scale).round().max(1.0) as u32;
        img.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3)
    } else {
        img.clone()
    }
}

fn encode_png(img: &image::DynamicImage, quality: CompressQuality) -> Result<Vec<u8>, String> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let work = match quality {
        CompressQuality::Lossless => img.clone(),
        CompressQuality::High => {
            let scaled = resize_if_larger(img, 2048);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 4, 4))
        }
        CompressQuality::Standard => {
            let scaled = resize_if_larger(img, 1440);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 10, 8))
        }
        CompressQuality::Compact => {
            let scaled = resize_if_larger(img, 1080);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 18, 16))
        }
    };
    let mut buf = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut buf, CompressionType::Best, FilterType::Adaptive);
    if has_transparent_pixels(&work) {
        let rgba = work.to_rgba8();
        encoder
            .write_image(&rgba, rgba.width(), rgba.height(), image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())?;
    } else {
        let rgb = work.to_rgb8();
        encoder
            .write_image(&rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

fn encode_webp(img: &image::DynamicImage, quality: CompressQuality) -> Result<Vec<u8>, String> {
    use image::codecs::webp::WebPEncoder;
    use image::ImageEncoder;
    let work = match quality {
        CompressQuality::Lossless => img.clone(),
        CompressQuality::High => {
            let scaled = resize_if_larger(img, 1800);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 4, 4))
        }
        CompressQuality::Standard => {
            let scaled = resize_if_larger(img, 1280);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 10, 8))
        }
        CompressQuality::Compact => {
            let scaled = resize_if_larger(img, 900);
            image::DynamicImage::ImageRgba8(quantize_channel_step(&scaled.to_rgba8(), 16, 16))
        }
    };
    let mut buf = Vec::new();
    let encoder = WebPEncoder::new_lossless(&mut buf);
    if has_transparent_pixels(&work) {
        let rgba = work.to_rgba8();
        encoder
            .write_image(&rgba, rgba.width(), rgba.height(), image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())?;
    } else {
        let rgb = work.to_rgb8();
        encoder
            .write_image(&rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

fn encode_jpg_tier(
    img: &image::DynamicImage,
    orig_bytes: u64,
    quality: CompressQuality,
) -> Result<Vec<u8>, String> {
    if quality == CompressQuality::Lossless {
        return encode_jpeg(&flatten_on_white(img), 96);
    }
    if quality == CompressQuality::High {
        let scaled = resize_if_larger(img, 1920);
        return encode_jpeg(&flatten_on_white(&scaled), 85);
    }
    let (ladder, target_cap): (&[(u32, u8)], usize) = match quality {
        CompressQuality::Standard => (
            &[(1600, 78), (1440, 68), (1280, 56), (1120, 46), (960, 36)],
            if orig_bytes > 512 * 1024 {
                300 * 1024
            } else {
                ((orig_bytes as usize) * 70 / 100).max(24 * 1024)
            },
        ),
        CompressQuality::Compact => (
            &[(1280, 56), (1080, 44), (900, 34), (720, 26)],
            if orig_bytes > 300 * 1024 {
                140 * 1024
            } else {
                ((orig_bytes as usize) * 55 / 100).max(16 * 1024)
            },
        ),
        _ => unreachable!(),
    };

    let mut work = img.clone();
    let mut best: Option<Vec<u8>> = None;
    for &(max_edge, q) in ladder {
        work = resize_if_larger(&work, max_edge);
        let bytes = encode_jpeg(&flatten_on_white(&work), q)?;
        let len = bytes.len();
        if best.as_ref().is_none_or(|b| len < b.len()) {
            best = Some(bytes);
        }
        if len <= target_cap && (len as u64) < orig_bytes {
            break;
        }
    }
    best.ok_or_else(|| "图片压缩失败".to_owned())
}

fn compress_single_image(
    path: &Path,
    format: CompressFormat,
    quality: CompressQuality,
) -> Result<(PathBuf, u64, u64), String> {
    let orig_bytes = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let img = load_image(path)?;
    let chosen = match format {
        CompressFormat::Auto => {
            if has_transparent_pixels(&img) || quality == CompressQuality::Lossless {
                CompressFormat::Png
            } else {
                CompressFormat::Jpg
            }
        }
        explicit => explicit,
    };
    let (ext, final_bytes) = match chosen {
        CompressFormat::Png => ("png", encode_png(&img, quality)?),
        CompressFormat::Webp => ("webp", encode_webp(&img, quality)?),
        CompressFormat::Jpg | CompressFormat::Auto => {
            ("jpg", encode_jpg_tier(&img, orig_bytes, quality)?)
        }
    };

    let parent = path.parent().ok_or("无法确定文件所在目录")?;
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let out = unique_output_path(parent, &stem, "_压缩", ext);
    std::fs::write(&out, &final_bytes).map_err(|e| e.to_string())?;
    Ok((out, orig_bytes, final_bytes.len() as u64))
}

fn compress_images(
    paths: &[PathBuf],
    format: CompressFormat,
    quality: CompressQuality,
) -> Result<(Vec<PathBuf>, u64, u64), String> {
    let targets: Vec<_> = paths
        .iter()
        .filter(|p| p.exists() && is_image(p))
        .collect();
    if targets.is_empty() {
        return Err("请选择至少一张图片".into());
    }
    let mut outputs = Vec::with_capacity(targets.len());
    let (mut before_total, mut after_total) = (0u64, 0u64);
    for path in targets {
        let (out, before, after) = compress_single_image(path, format, quality)?;
        before_total += before;
        after_total += after;
        outputs.push(out);
    }
    Ok((outputs, before_total, after_total))
}

fn stamp_tile_over(canvas: &mut image::RgbaImage, tile_w: u32, tile_h: u32, tile: &[u8]) {
    let (cw, ch) = canvas.dimensions();
    let step_x = (tile_w as i32 + (tile_w as i32 / 5).max(24)).max(1);
    let step_y = (tile_h as i32 + (tile_h as i32 / 4).max(24)).max(1);
    let buf = canvas.as_mut();

    let mut row_idx = 0i32;
    let mut gy = -(tile_h as i32) / 3;
    while gy < ch as i32 {
        let stagger = if row_idx % 2 != 0 { step_x / 2 } else { 0 };
        let mut gx = -(tile_w as i32) / 3 - stagger;
        while gx < cw as i32 {
            for ty in 0..tile_h {
                let dy = gy + ty as i32;
                if dy < 0 || dy >= ch as i32 {
                    continue;
                }
                for tx in 0..tile_w {
                    let dx = gx + tx as i32;
                    if dx < 0 || dx >= cw as i32 {
                        continue;
                    }
                    let si = ((ty * tile_w + tx) * 4) as usize;
                    let sa = tile[si + 3] as u32;
                    if sa == 0 {
                        continue;
                    }
                    let di = ((dy as u32 * cw + dx as u32) * 4) as usize;
                    let inv = 255 - sa;
                    buf[di] = ((tile[si] as u32 * sa + buf[di] as u32 * inv + 127) / 255) as u8;
                    buf[di + 1] =
                        ((tile[si + 1] as u32 * sa + buf[di + 1] as u32 * inv + 127) / 255) as u8;
                    buf[di + 2] =
                        ((tile[si + 2] as u32 * sa + buf[di + 2] as u32 * inv + 127) / 255) as u8;
                    buf[di + 3] = ((sa * 255 + buf[di + 3] as u32 * inv + 127) / 255).min(255) as u8;
                }
            }
            gx += step_x;
        }
        gy += step_y;
        row_idx += 1;
    }
}

fn watermark_single_image(path: &Path, label: &str) -> Result<PathBuf, String> {
    let img = load_image(path)?;
    let mut rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let font_px = ((w.min(h) as f32) * 0.036).clamp(18.0, 54.0);
    let (tile_w, tile_h, tile) = crate::platform::render_watermark_tile(label, font_px)
        .ok_or_else(|| "生成水印文字失败".to_owned())?;
    stamp_tile_over(&mut rgba, tile_w, tile_h, &tile);

    let parent = path.parent().ok_or("无法确定文件所在目录")?;
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let orig_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(orig_ext.as_str(), "jpg" | "jpeg" | "heic" | "heif") {
        let out = unique_output_path(parent, &stem, "_水印", "jpg");
        let rgb = flatten_on_white(&image::DynamicImage::ImageRgba8(rgba));
        let bytes = encode_jpeg(&rgb, 90)?;
        std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
        Ok(out)
    } else {
        let out = unique_output_path(parent, &stem, "_水印", "png");
        rgba.save(&out).map_err(|e| e.to_string())?;
        Ok(out)
    }
}

fn resolve_watermark_label(custom: &str) -> String {
    let trimmed = custom.trim();
    if trimmed.is_empty() {
        format!("仅供内部使用 · {}", chrono::Local::now().format("%Y-%m-%d"))
    } else {
        trimmed.to_owned()
    }
}

fn watermark_images(paths: &[PathBuf], custom_text: &str) -> Result<Vec<PathBuf>, String> {
    let targets: Vec<_> = paths
        .iter()
        .filter(|p| p.exists() && is_image(p))
        .collect();
    if targets.is_empty() {
        return Err("请选择至少一张图片".into());
    }
    let label = resolve_watermark_label(custom_text);
    let mut outputs = Vec::with_capacity(targets.len());
    for path in targets {
        outputs.push(watermark_single_image(path, &label)?);
    }
    Ok(outputs)
}

fn compress(paths: &[PathBuf]) -> Result<PathBuf, String> {
    use std::process::{Command, Stdio};
    let first = paths.first().ok_or("没有选中文件")?;
    let parent = first.parent().ok_or("无法确定文件所在目录")?;
    let stem = if paths.len() == 1 {
        first
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        "Archive".into()
    };
    let mut output = parent.join(format!("{stem}.zip"));
    let mut suffix = 2;
    while output.exists() {
        output = parent.join(format!("{stem} {suffix}.zip"));
        suffix += 1;
    }
    let mut command = Command::new("/usr/bin/ditto");
    command.args(["-c", "-k", "--sequesterRsrc", "--keepParent"]);
    for path in paths {
        command.arg(path);
    }
    let result = command
        .arg(&output)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| error.to_string())?;
    if result.status.success() {
        Ok(output)
    } else {
        let _ = std::fs::remove_file(&output);
        Err(String::from_utf8_lossy(&result.stderr).trim().to_owned())
    }
}

#[cfg(target_os = "macos")]
fn native_file_action(action: &str, paths: &[PathBuf]) -> Result<(), String> {
    mac_file_actions::perform(action, paths)
}

#[cfg(not(target_os = "macos"))]
fn native_file_action(_: &str, _: &[PathBuf]) -> Result<(), String> {
    Err("此操作仅支持 macOS".into())
}

#[cfg(target_os = "macos")]
fn trash_file(path: &Path) -> Result<PathBuf, String> {
    mac_file_actions::trash_single(path)
}

#[cfg(not(target_os = "macos"))]
fn trash_file(_: &Path) -> Result<PathBuf, String> {
    Err("此操作仅支持 macOS".into())
}

#[cfg(target_os = "macos")]
mod mac_file_actions {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use std::ffi::CString;
    use std::path::PathBuf;

    pub(super) fn perform(action: &str, paths: &[PathBuf]) -> Result<(), String> {
        unsafe {
            let pool: *mut AnyObject = msg_send![class!(NSAutoreleasePool), new];
            let urls: Vec<*mut AnyObject> = paths
                .iter()
                .map(|path| {
                    let path = CString::new(path.to_string_lossy().as_bytes()).ok()?;
                    let string: *mut AnyObject =
                        msg_send![class!(NSString), stringWithUTF8String: path.as_ptr()];
                    if string.is_null() {
                        return None;
                    }
                    let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: string];
                    (!url.is_null()).then_some(url)
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| "无法读取所选文件路径".to_owned())?;
            let items: *mut AnyObject =
                msg_send![class!(NSArray), arrayWithObjects: urls.as_ptr(), count: urls.len()];
            let result = match action {
                "copy" => {
                    let pasteboard: *mut AnyObject =
                        msg_send![class!(NSPasteboard), generalPasteboard];
                    let _: isize = msg_send![pasteboard, clearContents];
                    let copied: bool = msg_send![pasteboard, writeObjects: items];
                    if copied {
                        Ok(())
                    } else {
                        Err("无法将文件放入剪贴板".into())
                    }
                }
                "airdrop" => {
                    let service_name = CString::new("com.apple.share.AirDrop.send").unwrap();
                    let name: *mut AnyObject =
                        msg_send![class!(NSString), stringWithUTF8String: service_name.as_ptr()];
                    let service: *mut AnyObject =
                        msg_send![class!(NSSharingService), sharingServiceNamed: name];
                    if service.is_null() {
                        Err("隔空投送服务不可用".into())
                    } else {
                        let _: () = msg_send![service, performWithItems: items];
                        Ok(())
                    }
                }
                "share" => {
                    let picker: *mut AnyObject = msg_send![class!(NSSharingServicePicker), alloc];
                    let picker: *mut AnyObject = msg_send![picker, initWithItems: items];
                    let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                    let window: *mut AnyObject = msg_send![app, keyWindow];
                    if picker.is_null() || window.is_null() {
                        Err("无法打开系统分享菜单".into())
                    } else {
                        let view: *mut AnyObject = msg_send![window, contentView];
                        if view.is_null() {
                            Err("无法打开系统分享菜单".into())
                        } else {
                            #[repr(C)]
                            struct Point {
                                x: f64,
                                y: f64,
                            }
                            #[repr(C)]
                            struct Size {
                                width: f64,
                                height: f64,
                            }
                            #[repr(C)]
                            struct Rect {
                                origin: Point,
                                size: Size,
                            }
                            unsafe impl objc2::Encode for Point {
                                const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
                                    "CGPoint",
                                    &[f64::ENCODING, f64::ENCODING],
                                );
                            }
                            unsafe impl objc2::Encode for Size {
                                const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
                                    "CGSize",
                                    &[f64::ENCODING, f64::ENCODING],
                                );
                            }
                            unsafe impl objc2::Encode for Rect {
                                const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
                                    "CGRect",
                                    &[Point::ENCODING, Size::ENCODING],
                                );
                            }
                            let bounds: Rect = msg_send![view, bounds];
                            let _: () = msg_send![picker, showRelativeTo: bounds, ofView: view, preferredEdge: 3_isize];
                            let _: *mut AnyObject = msg_send![picker, autorelease];
                            Ok(())
                        }
                    }
                }
                _ => Err("不支持的文件操作".into()),
            };
            let _: () = msg_send![pool, drain];
            result
        }
    }

    pub(super) fn trash_single(path: &std::path::Path) -> Result<PathBuf, String> {
        unsafe {
            let pool: *mut AnyObject = msg_send![class!(NSAutoreleasePool), new];
            let raw = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| "无效文件路径".to_owned())?;
            let ns_path: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: raw.as_ptr()];
            let url: *mut AnyObject = if ns_path.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![class!(NSURL), fileURLWithPath: ns_path]
            };
            if url.is_null() {
                let _: () = msg_send![pool, drain];
                return Err("无法读取所选文件路径".into());
            }
            let fm: *mut AnyObject = msg_send![class!(NSFileManager), defaultManager];
            let mut out_url: *mut AnyObject = std::ptr::null_mut();
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = msg_send![
                fm,
                trashItemAtURL: url,
                resultingItemURL: &mut out_url,
                error: &mut error
            ];
            let res = if ok {
                let trashed_path = if !out_url.is_null() {
                    let p: *mut AnyObject = msg_send![out_url, path];
                    let ptr: *const std::ffi::c_char = if p.is_null() {
                        std::ptr::null()
                    } else {
                        msg_send![p, UTF8String]
                    };
                    if ptr.is_null() {
                        path.to_path_buf()
                    } else {
                        PathBuf::from(std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned())
                    }
                } else {
                    path.to_path_buf()
                };
                Ok(trashed_path)
            } else {
                let desc = if !error.is_null() {
                    let s: *mut AnyObject = msg_send![error, localizedDescription];
                    let ptr: *const std::ffi::c_char = if s.is_null() {
                        std::ptr::null()
                    } else {
                        msg_send![s, UTF8String]
                    };
                    if ptr.is_null() {
                        "无法将文件移至废纸篓".to_owned()
                    } else {
                        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
                    }
                } else {
                    "无法将文件移至废纸篓".to_owned()
                };
                Err(desc)
            };
            let _: () = msg_send![pool, drain];
            res
        }
    }
}

pub fn choose_files(accept: impl Fn(Vec<PathBuf>) + 'static) {
    #[cfg(target_os = "macos")]
    unsafe {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        let panel: *mut AnyObject = msg_send![class!(NSOpenPanel), openPanel];
        let _: () = msg_send![panel, setAllowsMultipleSelection: true];
        let _: () = msg_send![panel, setCanChooseDirectories: true];
        let _: () = msg_send![panel, setCanChooseFiles: true];
        let callback = block2::RcBlock::new(move |response: isize| {
            if response != 1 {
                return;
            }
            let urls: *mut AnyObject = msg_send![panel, URLs];
            let count: usize = msg_send![urls, count];
            let mut paths = Vec::new();
            for index in 0..count {
                let url: *mut AnyObject = msg_send![urls, objectAtIndex: index];
                let path: *mut AnyObject = msg_send![url, path];
                if path.is_null() {
                    continue;
                }
                let utf8: *const std::ffi::c_char = msg_send![path, UTF8String];
                if !utf8.is_null() {
                    paths.push(PathBuf::from(
                        std::ffi::CStr::from_ptr(utf8)
                            .to_string_lossy()
                            .into_owned(),
                    ));
                }
            }
            accept(paths);
        });
        let _: () = msg_send![panel, beginWithCompletionHandler: &*callback];
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = accept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(path: PathBuf, pinned: bool, added_at: u64) -> Entry {
        Entry {
            path,
            pinned,
            added_at,
        }
    }

    #[test]
    fn legacy_shelf_records_gain_defaults_without_losing_paths() {
        let stored: Stored = serde_json::from_str(r#"[{"path":"/tmp/报告.xlsx"}]"#).unwrap();
        let Stored::Legacy(entries) = stored else {
            panic!("expected legacy records");
        };
        assert_eq!(entries[0].path, PathBuf::from("/tmp/报告.xlsx"));
        assert!(!entries[0].pinned);
        assert_eq!(entries[0].added_at, 0);
        let document = Document {
            entries,
            remove_after_drag: true,
            sort: Sort::Name,
            ..Default::default()
        };
        let bytes = serde_json::to_vec(&document).unwrap();
        let Stored::Current(restored) = serde_json::from_slice(&bytes).unwrap() else {
            panic!("expected current document");
        };
        assert_eq!(restored.entries.len(), 1);
        assert!(restored.remove_after_drag);
        assert!(restored.sort == Sort::Name);
    }

    #[test]
    fn pinned_entries_stay_first_when_sorting_by_name_or_time() {
        let mut shelf = Shelf::default();
        shelf.document.entries = vec![
            sample_entry("b.txt".into(), false, 10),
            sample_entry("z.txt".into(), true, 1),
            sample_entry("a.txt".into(), false, 20),
        ];
        let paths = |s: &Shelf| {
            s.ordered()
                .into_iter()
                .map(|entry| name(&entry.path))
                .collect::<Vec<_>>()
        };
        assert_eq!(paths(&shelf), ["z.txt", "a.txt", "b.txt"]);
        shelf.document.sort = Sort::Name;
        assert_eq!(paths(&shelf), ["z.txt", "a.txt", "b.txt"]);
    }

    #[test]
    fn group_drag_respects_selection_and_cancellation_keeps_entries() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let first = root.join("Cargo.toml");
        let second = root.join("src/main.rs");
        let mut shelf = Shelf::default();
        shelf.document.entries = vec![
            sample_entry(first.clone(), false, 1),
            sample_entry(second.clone(), false, 2),
        ];
        assert_eq!(shelf.drag_paths(None).len(), 2);
        shelf.select(&first);
        assert_eq!(shelf.drag_paths(None).len(), 2);
        assert_eq!(shelf.drag_paths(Some(&second)), [second.clone()]);
        shelf.multi_select = true;
        shelf.select(&second);
        assert_eq!(shelf.drag_paths(Some(&first)).len(), 2);
        shelf.dragging = shelf.drag_paths(None);
        shelf.document.remove_after_drag = true;
        shelf.finish_drag(DragOutcome::Cancelled);
        assert_eq!(shelf.document.entries.len(), 2);
        assert!(shelf.dragging.is_empty());
    }
    #[test]
    fn grid_click_selects_a_file_without_opening_a_separate_window() {
        use crate::home::Layout;
        use crate::island::{Notch, view};
        use rune::{Env, Runtime};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let notch = Notch {
            w: 200.0,
            h: 32.0,
            has: true,
            screen: (1512.0, 982.0),
        };
        let mut island = Island::new(notch, Layout::default());
        island.file_shelf.document.entries = vec![sample_entry(path.clone(), false, 1)];
        island.expanded = true;
        island.selected = Some("file-shelf".into());
        let size = (island.canvas_w(), crate::island::CANVAS_H);
        let mut runtime = Runtime::new(island, view, size, Env::default());
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let (x, y) = runtime
            .find(&format!("shelf/tile/{}", path.display()))
            .unwrap();
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.file_shelf.selected.contains(&path));
        assert!(runtime.find("shelf/drag-all").is_some());
        assert!(runtime.find("shelf/action/preview").is_some());
        assert!(runtime.find("shelf/action/remove").is_some());
    }

    #[test]
    fn right_clicking_a_file_opens_its_context_menu_once() {
        use crate::home::Layout;
        use crate::island::{Notch, view};
        use rune::{Env, Runtime};
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let notch = Notch {
            w: 200.0,
            h: 32.0,
            has: true,
            screen: (1512.0, 982.0),
        };
        let mut island = Island::new(notch, Layout::default());
        island.file_shelf.document.entries = vec![sample_entry(path.clone(), false, 1)];
        island.expanded = true;
        island.selected = Some("file-shelf".into());
        let size = (island.canvas_w(), crate::island::CANVAS_H);
        let mut runtime = Runtime::new(island, view, size, Env::default());
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let (x, y) = runtime
            .find(&format!("shelf/tile/{}", path.display()))
            .unwrap();
        runtime.pointer_move(x, y);
        runtime.secondary_down(x, y);
        runtime.secondary_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.popup_menu().is_some());
        assert!(runtime.state.context_menu_open);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.popup_menu().is_some(),
            "the opening click must not dismiss the menu"
        );
        runtime.resolve_popup(None).unwrap();
        assert!(!runtime.state.context_menu_open);
    }

    #[test]
    fn compress_image_shrinks_large_png_to_kb_range() {
        let dir = std::env::temp_dir().join(format!("opennook-img-compress-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("sample.png");
        let mut rgba = image::RgbaImage::new(1600, 1200);
        // Pseudo-random gradient + fine texture keeps PNG > 1 MB so compression ratio is realistic.
        let mut seed = 0x1234_5678u32;
        for (x, y, px) in rgba.enumerate_pixels_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (seed >> 26) as u8;
            *px = image::Rgba([
                ((x * 255 / 1600) as u8).saturating_add(n),
                ((y * 255 / 1200) as u8).saturating_add(n >> 1),
                (((x ^ y) & 0xff) as u8).saturating_add(n >> 2),
                255,
            ]);
        }
        rgba.save(&src).unwrap();
        let (outputs, before, after) = compress_images(
            std::slice::from_ref(&src),
            CompressFormat::Jpg,
            CompressQuality::Standard,
        )
        .unwrap();
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].exists());
        assert_eq!(outputs[0].extension().and_then(|e| e.to_str()), Some("jpg"));
        assert!(before > 500 * 1024);
        assert!(after <= 300 * 1024, "expected KB output <= 300 KB, got {after} B");

        // Verify PNG format selection + Lossless quality outputs lossless .png with exact dimensions.
        let (png_out, _, _) = compress_images(
            std::slice::from_ref(&src),
            CompressFormat::Png,
            CompressQuality::Lossless,
        )
        .unwrap();
        assert_eq!(png_out[0].extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(image::open(&png_out[0]).unwrap().to_rgba8().dimensions(), (1600, 1200));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn watermark_image_stamps_visible_watermark() {
        let dir = std::env::temp_dir().join(format!("opennook-img-wm-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("card.png");
        let base = image::RgbaImage::from_pixel(640, 400, image::Rgba([30, 80, 160, 255]));
        base.save(&src).unwrap();
        let outputs = watermark_images(std::slice::from_ref(&src), "测试水印 2026").unwrap();
        assert_eq!(outputs.len(), 1);
        let stamped = image::open(&outputs[0]).unwrap().to_rgba8();
        assert_eq!(stamped.dimensions(), (640, 400));
        let changed = stamped
            .pixels()
            .zip(base.pixels())
            .filter(|(a, b)| a.0 != b.0)
            .count();
        assert!(changed > 200, "watermark should paint visible pixels");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn trash_file_moves_item_to_macos_trash() {
        let tmp = std::env::temp_dir().join(format!("opennook-trash-test-{}.txt", std::process::id()));
        std::fs::write(&tmp, b"hello").unwrap();
        assert!(tmp.exists());
        let trashed = trash_file(&tmp).unwrap();
        assert!(!tmp.exists(), "original file should be moved to Trash");
        assert!(trashed.exists(), "trashed file should exist at resulting Trash path");
        let _ = std::fs::remove_file(&trashed);
    }
}
