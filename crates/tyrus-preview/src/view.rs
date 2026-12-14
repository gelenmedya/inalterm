//! The panel: a header with the file's name and what can be done with it, the picture or the text below.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use tyrus_ui::icons::{IconName, icon, names};
use tyrus_ui::widgets::{divider_h, icon_button};
use tyrus_ui::{Theme, t};

use crate::note::{Mode, NoteEvent, NoteView};
use crate::picture_view::PictureView;
use crate::{PreviewEvent, kanban, note, picture, picture_view, text};

actions!(preview, [Close]);

const CONTEXT: &str = "Preview";

static TR: &[(&str, &str)] = &[
    ("Zoom in", "Yakınlaştır"),
    ("Zoom out", "Uzaklaştır"),
    ("Fit", "Sığdır"),
    ("Actual size", "Gerçek boyut"),
    ("Close", "Kapat"),
    ("This picture can't be shown", "Bu görsel gösterilemiyor"),
    ("The file is gone", "Dosya artık yok"),
    ("Preview", "Önizleme"),
    ("Edit", "Düzenle"),
    ("Not saved yet", "Henüz kaydedilmedi"),
    ("This file is too big to open here", "Bu dosya burada açılamayacak kadar büyük"),
    ("This file is not UTF-8 text", "Bu dosya UTF-8 metin değil"),
    ("This file can't be read", "Bu dosya okunamıyor"),
    ("Something else changed this file. Your changes are not saved.", "Bu dosyayı başka bir program değiştirdi. Senin değişikliklerin kaydedilmedi."),
    ("This file was deleted.", "Bu dosya silindi."),
    ("This file can't be saved:", "Bu dosya kaydedilemiyor:"),
    ("Load the new one", "Yenisini yükle"),
    ("Keep mine", "Benimkini kaydet"),
    ("Save it again", "Yeniden kaydet"),
    ("Try again", "Tekrar dene"),
    ("Close without saving", "Kaydetmeden kapat"),
    ("Board", "Pano"),
    ("This note is empty", "Bu not boş"),
    ("Make it a Kanban board", "Kanban panosu yap"),
    ("Archive completed cards", "Biten kartları arşivle"),
    ("Board settings", "Pano ayarları"),
    ("Use the whole window", "Tüm pencereyi kullan"),
    ("Back beside the terminal", "Terminalin yanına al"),
    ("Search cards", "Kartlarda ara"),
    ("Add a list", "Liste ekle"),
    ("Add list", "Ekle"),
    ("Add a card", "Kart ekle"),
    ("Add card", "Ekle"),
    ("Cancel", "Vazgeç"),
    ("Card title…", "Kart başlığı…"),
    ("List title…", "Liste başlığı…"),
    ("Cards in this list are done", "Kartlar tamamlanmış sayılsın"),
    ("There is no such note:", "Böyle bir not yok:"),
    ("The note can't be made:", "Not oluşturulamadı:"),
    ("Edit list", "Listeyi düzenle"),
    ("Insert list before", "Önüne liste ekle"),
    ("Insert list after", "Arkasına liste ekle"),
    ("Sort by card text", "Metne göre sırala"),
    ("Sort by date", "Tarihe göre sırala"),
    ("Sort by tags", "Etikete göre sırala"),
    ("Archive cards", "Kartları arşivle"),
    ("Archive list", "Listeyi arşivle"),
    ("Delete list", "Listeyi sil"),
    ("Delete the list and its {n} cards", "Listeyi ve {n} kartını sil"),
    ("Edit card", "Kartı düzenle"),
    ("New note from card", "Karttan yeni not"),
    ("Copy link to card", "Kartın bağlantısını kopyala"),
    ("Duplicate card", "Kartı çoğalt"),
    ("Split card", "Kartı satırlarına böl"),
    ("Insert card before", "Önüne kart ekle"),
    ("Insert card after", "Arkasına kart ekle"),
    ("Move to top", "En üste taşı"),
    ("Move to bottom", "En alta taşı"),
    ("Move to list…", "Listeye taşı…"),
    ("Add date", "Tarih ekle"),
    ("Edit date", "Tarihi değiştir"),
    ("Remove date", "Tarihi kaldır"),
    ("Add time", "Saat ekle"),
    ("Edit time", "Saati değiştir"),
    ("Remove time", "Saati kaldır"),
    ("Archive card", "Kartı arşivle"),
    ("Delete card", "Kartı sil"),
    ("Check boxes on cards", "Kartlarda onay kutusu"),
    ("New cards on top", "Yeni kartlar en üste"),
    ("Enter starts a new line", "Enter yeni satır açsın"),
    ("Tags below the card", "Etiketler kartın altında"),
    ("Dates below the card", "Tarihler kartın altında"),
    ("Days left", "Kalan gün"),
    ("Date on archived cards", "Arşivlenen karta tarih"),
    ("Wider lists", "Listeleri genişlet"),
    ("Narrower lists", "Listeleri daralt"),
    ("Usual width", "Normal genişlik"),
    ("today", "bugün"),
    ("tomorrow", "yarın"),
    ("yesterday", "dün"),
    ("in {n} days", "{n} gün sonra"),
    ("{n} days ago", "{n} gün önce"),
];

enum Content {
    Empty,
    Picture(Entity<PictureView>),
    Note(Entity<NoteView>),
}

pub struct PreviewPanel {
    path: Option<PathBuf>,
    content: Content,
    expanded: bool,
    focus_handle: FocusHandle,
    _content: Vec<Subscription>,
    _theme: Subscription,
}

impl EventEmitter<PreviewEvent> for PreviewPanel {}

impl Focusable for PreviewPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn init(cx: &mut App) {
    tyrus_ui::i18n::add_turkish(TR);
    cx.bind_keys([KeyBinding::new("escape", Close, Some(CONTEXT))]);
    picture_view::init(cx);
    note::init(cx);
    kanban::init(cx);
}

impl PreviewPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            path: None,
            content: Content::Empty,
            expanded: false,
            focus_handle: cx.focus_handle(),
            _content: Vec::new(),
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Shows `path`: a picture, or text with Markdown drawn. The file before it stays when its changes can't be saved
    /// (false); the panel says why.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let picture = picture::format_of(&path).is_some();
        let same = self.path.as_ref() == Some(&path)
            && match &self.content {
                Content::Picture(_) => picture,
                Content::Note(_) => !picture,
                Content::Empty => false,
            };
        if !same {
            if !self.save(cx) {
                return false;
            }
            if picture {
                let view = cx.new(|cx| PictureView::new(path.clone(), cx));
                self._content = vec![cx.observe(&view, |_, _, cx| cx.notify())];
                self.content = Content::Picture(view);
                self.path = Some(path);
            } else {
                let mode = if text::is_markdown(&path) { Mode::Preview } else { Mode::Edit };
                self.open_note(path, mode, window, cx);
            }
        }
        self.focus(window, cx);
        cx.notify();
        true
    }

    /// Opens `path` in the panel's editor, whatever kind of text it is (an SVG too).
    pub fn edit(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match &self.content {
            Content::Note(note) if self.path.as_ref() == Some(&path) => {
                note.clone().update(cx, |n, cx| n.set_mode(Mode::Edit, window, cx));
            }
            _ => {
                if !self.save(cx) {
                    return false;
                }
                self.open_note(path, Mode::Edit, window, cx);
            }
        }
        self.focus(window, cx);
        cx.notify();
        true
    }

    fn open_note(&mut self, path: PathBuf, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| NoteView::new(path.clone(), mode, window, cx));
        self._content = vec![
            cx.observe(&view, |_, _, cx| cx.notify()),
            cx.subscribe(&view, |_, _, e: &NoteEvent, cx| match e {
                NoteEvent::Close => cx.emit(PreviewEvent::Close),
                NoteEvent::Open(path) => cx.emit(PreviewEvent::Open(path.clone())),
            }),
        ];
        self.content = Content::Note(view);
        self.path = Some(path);
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        match &self.content {
            Content::Note(note) => note.update(cx, |n, cx| n.focus(window, cx)),
            Content::Picture(p) => p.read(cx).focus_handle(cx).focus(window, cx),
            Content::Empty => self.focus_handle.focus(window, cx),
        }
    }

    /// Whether a Kanban board is shown: it wants more room than a text.
    pub fn is_board(&self, cx: &App) -> bool {
        matches!(&self.content, Content::Note(n) if n.read(cx).is_board())
    }

    /// The app gave the board the whole window, or took it back.
    pub fn set_expanded(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.expanded != on {
            self.expanded = on;
            cx.notify();
        }
    }

    /// Writes what is not on disk yet. False when that can't be done without asking: the panel shows the question.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.content {
            Content::Note(note) => note.clone().update(cx, |n, cx| n.flush(cx)),
            _ => true,
        }
    }

    /// Lets go of the file and the picture's memory.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.path = None;
        self.content = Content::Empty;
        self._content.clear();
        cx.notify();
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let name: SharedString =
            self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
        let (glyph, unsaved, tools) = match &self.content {
            Content::Empty => (IconName::File, false, None),
            Content::Picture(v) => (IconName::Image, false, Some(v.update(cx, |v, cx| v.tools(window, cx)))),
            Content::Note(v) => {
                let tools = v.update(cx, |v, cx| v.tools(cx));
                (IconName::FileText, v.read(cx).unsaved(cx), tools)
            }
        };
        let (grow, tip) = if self.expanded { (IconName::Minimize2, t!("Back beside the terminal")) } else { (IconName::Maximize2, t!("Use the whole window")) };
        let expand = self.is_board(cx).then(|| {
            icon_button("preview-expand", grow).size(px(24.)).tooltip(tip).on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Expand)))
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .h(px(34.))
            .pl(px(12.))
            .pr(px(6.))
            .text_size(px(12.))
            .child(icon(glyph, px(13.), p.accent))
            .child(
                div().flex_1().min_w_0().flex().items_center().gap(px(6.)).child(div().min_w_0().truncate().text_color(p.text).child(name)).children(
                    unsaved.then(|| {
                        div()
                            .id("preview-unsaved")
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(p.text_tertiary)
                            .tooltip(|w, cx| tyrus_ui::widgets::tooltip(t!("Not saved yet").into(), None, w, cx))
                    }),
                ),
            )
            .children(tools)
            .children(expand)
            .child(
                icon_button("preview-close", names::CLOSE)
                    .size(px(24.))
                    .tooltip(t!("Close"))
                    .keys("escape")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Close))),
            )
            .into_any_element()
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(window, cx);
        let body = match &self.content {
            Content::Empty => div().into_any_element(),
            Content::Picture(v) => v.clone().into_any_element(),
            Content::Note(v) => v.clone().into_any_element(),
        };
        div()
            .id("preview")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PreviewEvent::Close)))
            .child(header)
            .child(divider_h(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}
