//! Honest previews for the New run page's sources.
//!
//! A preview is chosen from the real file's name and bytes, never from a
//! fixture: Markdown renders through the family's read-only renderer (so task
//! ticks are ticks, not editable boxes), an image draws the bytes the decoder
//! already produced for its attachment, text and logs get a monospace reader,
//! and anything unknown or binary becomes a metadata notice rather than a wall
//! of replacement characters. Every copy is still written byte for byte when
//! the run is created; the preview only decides how it is shown.

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, FontWeight, div, px, relative};
use warpui_kit_core::icon;
use warpui_kit_markdown::LiveEditorState;

use crate::run_create::Attachment;
use crate::theme;

/// How a real source is shown at full size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewKind {
    /// Markdown through the family's read-only renderer.
    Markdown,
    /// An image the attachment decoder already decoded.
    Image,
    /// UTF-8 text or a log in a monospace reader.
    Text,
    /// Unknown, binary or unreadable bytes as a metadata notice.
    Notice,
}

impl PreviewKind {
    /// The stable word a probe and selector use for this kind.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Image => "image",
            Self::Text => "text",
            Self::Notice => "notice",
        }
    }
}

/// The Markdown text of `attachment`, when its bytes are readable UTF-8.
pub(crate) fn markdown_text(attachment: &Attachment) -> Option<String> {
    let name = attachment.name.to_ascii_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    if !matches!(extension, "md" | "markdown") {
        return None;
    }
    utf8_text(attachment)
}

/// The text of a source when its bytes are readable UTF-8.
pub(crate) fn utf8_text(attachment: &Attachment) -> Option<String> {
    if attachment.bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(attachment.bytes.as_slice())
        .ok()
        .map(str::to_owned)
}

fn extension_of(name: &str) -> String {
    name.rsplit_once('.')
        .map_or(String::new(), |(_, extension)| {
            extension.to_ascii_lowercase()
        })
}

fn is_text_extension(extension: &str) -> bool {
    matches!(
        extension,
        "txt"
            | "log"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "py"
            | "sh"
            | "bash"
            | "zsh"
            | "css"
            | "html"
            | "htm"
            | "xml"
            | "csv"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "trace"
    )
}

/// The preview kind the real bytes warrant.
pub(crate) fn preview_kind(attachment: &Attachment) -> PreviewKind {
    let extension = extension_of(&attachment.name);
    if matches!(extension.as_str(), "md" | "markdown") {
        return if markdown_text(attachment).is_some() {
            PreviewKind::Markdown
        } else {
            PreviewKind::Notice
        };
    }
    if attachment.mime.starts_with("image/") {
        return if attachment.image.is_some() {
            PreviewKind::Image
        } else {
            PreviewKind::Notice
        };
    }
    if is_text_extension(&extension) {
        return if utf8_text(attachment).is_some() {
            PreviewKind::Text
        } else {
            PreviewKind::Notice
        };
    }
    PreviewKind::Notice
}

/// A human size for the notice and preview meta line.
pub(crate) fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f32 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f32 / (1024. * 1024.))
    }
}

/// The short metadata line a preview header and notice show.
pub(crate) fn meta_text(attachment: &Attachment) -> String {
    format!(
        "{} · {}",
        attachment.mime,
        human_size(attachment.bytes.len())
    )
}

/// The notice's own words: why there is no rendered preview, plus the real
/// metadata a person can still use to identify the file.
pub(crate) fn notice_text(attachment: &Attachment) -> String {
    format!(
        "{}\n{} · {}\n{}",
        attachment.name,
        attachment.mime,
        human_size(attachment.bytes.len()),
        notice_reason(attachment)
    )
}

fn notice_reason(attachment: &Attachment) -> &'static str {
    let extension = extension_of(&attachment.name);
    if attachment.mime.starts_with("image/") {
        "This image could not be decoded."
    } else if matches!(extension.as_str(), "md" | "markdown") || is_text_extension(&extension) {
        "The file is not readable UTF-8 text."
    } else {
        "There is no preview for this file type."
    }
}

/// Render the selected source's real bytes for `kind`.
///
/// The Markdown editor is owned by the page and passed in so a keystroke in
/// another field does not rebuild the document every frame.
pub(crate) fn render(
    attachment: &Attachment,
    kind: PreviewKind,
    editor: Option<&Entity<LiveEditorState>>,
    cx: &App,
) -> AnyElement {
    let root = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .text_size(px(theme::font_body()))
        .text_color(theme::text());
    match kind {
        PreviewKind::Markdown => match editor {
            Some(editor) => root
                .debug_selector(|| "flow-new-run-preview-markdown".into())
                .child(warpui_kit_markdown::render_read_only_document(editor, cx))
                .into_any_element(),
            None => notice(attachment, "The Markdown preview could not be prepared."),
        },
        PreviewKind::Image => {
            let image = attachment.image.clone();
            let boxed = div()
                .debug_selector(|| "flow-new-run-preview-image".into())
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::well())
                .p(px(12.));
            match image {
                Some(image) => boxed
                    .child(
                        gpui::img(image)
                            .w_full()
                            .h(px(theme::scaled(440.)))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .into_any_element(),
                None => boxed
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child("The image could not be decoded.")
                            .child(meta_text(attachment)),
                    )
                    .into_any_element(),
            }
        }
        PreviewKind::Text => {
            let text = utf8_text(attachment).unwrap_or_default();
            let mut reader = root
                .debug_selector(|| "flow-new-run-preview-text".into())
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .line_height(relative(1.6))
                .text_color(theme::text_dim());
            for (index, line) in text.lines().enumerate() {
                let selector = format!("flow-new-run-preview-text-line-{index}");
                reader = reader.child(
                    div()
                        .debug_selector(move || selector.clone())
                        .whitespace_normal()
                        .child(if line.is_empty() {
                            " ".to_owned()
                        } else {
                            line.to_owned()
                        }),
                );
            }
            reader.into_any_element()
        }
        PreviewKind::Notice => notice(attachment, notice_reason(attachment)),
    }
}

/// The metadata card an unknown, binary or unreadable source gets.
fn notice(attachment: &Attachment, reason: &str) -> AnyElement {
    div()
        .debug_selector(|| "flow-new-run-preview-notice".into())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .p(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(
                    "icons/icon-file.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(attachment.name.clone()),
                ),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(meta_text(attachment)),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .child(reason.to_owned()),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child("It will still be copied into attachments/ when the run is created."),
        )
        .into_any_element()
}
