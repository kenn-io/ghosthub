//! Native GPUI file preview window for terminal file links.
//!
//! Renders images (PNG, JPEG, GIF, WebP, BMP, TIFF), PDFs (via pure-Rust
//! `hayro`), and plain UTF-8 text directly in-process from the preview's
//! private `0700` folder without launching external applications. Dropping or
//! closing the window cancels any in-flight transfer and deletes the folder.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, FocusHandle, Focusable, FontWeight, ImageFormat,
    IntoElement, KeyDownEvent, MouseButton as GpuiMouseButton, ObjectFit, Render, RenderImage,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowDecorations, WindowOptions, div, img, prelude::*, px, size,
};
use image::{ImageDecoder, ImageReader};
use workspace::{TerminalFilePreview, TerminalFilePreviewState};

use super::icons::Icon;
use super::{UI_MONOSPACE_FONT, theme, window_control};

const PREVIEW_WINDOW_WIDTH: f32 = 780.0;
const PREVIEW_WINDOW_HEIGHT: f32 = 600.0;
const PREVIEW_TITLEBAR_HEIGHT: f32 = 40.0;
const MAX_IMAGE_DECODE_DIMENSION: u32 = 16_384;
const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;
const PDF_TARGET_SCALE: f32 = 2.0;
const PDF_MAX_RASTER_PIXELS: u32 = 2_400;
const PDF_MAX_RASTER_EDGE: f32 = 2_400.0;
const MAX_TEXT_PREVIEW_BYTES: usize = 512 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct PdfPageState {
    displayed_page: usize,
    requested_page: usize,
    page_count: usize,
    generation: u64,
    in_flight: Option<(usize, u64)>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum PdfRenderCompletion {
    Apply,
    Discard,
    DiscardAndRender { page: usize, generation: u64 },
}

impl PdfPageState {
    const fn new(page_count: usize) -> Self {
        Self {
            displayed_page: 0,
            requested_page: 0,
            page_count,
            generation: 0,
            in_flight: None,
        }
    }

    fn step(&mut self, delta: isize) -> Option<(usize, u64)> {
        let target = self.requested_page.saturating_add_signed(delta);
        if target >= self.page_count || target == self.requested_page {
            return None;
        }
        self.requested_page = target;
        self.generation = self.generation.wrapping_add(1);
        if self.in_flight.is_some() || self.requested_page == self.displayed_page {
            return None;
        }
        let request = (self.requested_page, self.generation);
        self.in_flight = Some(request);
        Some(request)
    }

    fn page_label(&self) -> String {
        if self.requested_page == self.displayed_page {
            format!("{} / {}", self.displayed_page + 1, self.page_count)
        } else {
            format!("Loading {} / {}…", self.requested_page + 1, self.page_count)
        }
    }

    fn finish_render(
        &mut self,
        page: usize,
        generation: u64,
        succeeded: bool,
    ) -> PdfRenderCompletion {
        if self.in_flight == Some((page, generation)) {
            self.in_flight = None;
        }
        if generation == self.generation && page == self.requested_page {
            if succeeded {
                self.displayed_page = page;
            }
            return PdfRenderCompletion::Apply;
        }
        if self.in_flight.is_none() && self.requested_page != self.displayed_page {
            let next = (self.requested_page, self.generation);
            self.in_flight = Some(next);
            return PdfRenderCompletion::DiscardAndRender {
                page: next.0,
                generation: next.1,
            };
        }
        PdfRenderCompletion::Discard
    }
}

enum DecodedPreview {
    Image {
        image: Arc<RenderImage>,
        png_bytes: Arc<Vec<u8>>,
        width: u32,
        height: u32,
    },
    Pdf {
        pdf_bytes: Arc<Vec<u8>>,
        pagination: PdfPageState,
        page_image: Arc<RenderImage>,
    },
    Text {
        content: String,
        truncated: bool,
    },
}

enum PreviewState {
    Loading,
    Ready(DecodedPreview),
    Error(String),
}

pub(super) struct FilePreviewWindowView {
    title: String,
    subtitle: String,
    preview: Option<TerminalFilePreview>,
    state: PreviewState,
    focus: FocusHandle,
    copied_feedback: bool,
    copy_generation: u64,
}

impl FilePreviewWindowView {
    fn new(preview: TerminalFilePreview, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = preview.title().to_owned();
        let subtitle = preview.subtitle().to_owned();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let view = Self {
            title,
            subtitle,
            preview: Some(preview),
            state: PreviewState::Loading,
            focus,
            copied_feedback: false,
            copy_generation: 0,
        };
        Self::start_fetch_observer(cx);
        view
    }

    fn close_preview(&mut self) {
        self.preview.take();
    }

    fn start_fetch_observer(cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            let ready_path = loop {
                let status = view.update(cx, |this, _| {
                    this.preview.as_ref().map(TerminalFilePreview::state)
                });
                match status {
                    Ok(Some(TerminalFilePreviewState::Loading)) => {
                        cx.background_executor().timer(POLL_INTERVAL).await;
                    }
                    Ok(Some(TerminalFilePreviewState::Ready { path, .. })) => {
                        break Some(path);
                    }
                    Ok(Some(TerminalFilePreviewState::Failed(message))) => {
                        let _ = view.update(cx, |this, cx| {
                            this.state = PreviewState::Error(message);
                            cx.notify();
                        });
                        return;
                    }
                    Ok(None) | Err(_) => return,
                }
            };
            let Some(path) = ready_path else {
                return;
            };
            let decoded = cx
                .background_executor()
                .spawn(async move { load_preview_from_path(&path) })
                .await;
            let _ = view.update(cx, |this, cx| {
                // If the window closed while decoding, discard the result.
                if this.preview.is_none() {
                    return;
                }
                this.state = match decoded {
                    Ok(content) => PreviewState::Ready(content),
                    Err(message) => PreviewState::Error(message),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_image(&mut self, cx: &mut Context<Self>) {
        let PreviewState::Ready(DecodedPreview::Image { png_bytes, .. }) = &self.state else {
            return;
        };
        let item = ClipboardItem::new_image(&gpui::Image::from_bytes(
            ImageFormat::Png,
            (**png_bytes).clone(),
        ));
        cx.write_to_clipboard(item);
        self.copied_feedback = true;
        self.copy_generation = self.copy_generation.wrapping_add(1);
        let generation = self.copy_generation;
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(COPY_FEEDBACK_DURATION).await;
            let _ = view.update(cx, |this, cx| {
                if this.copy_generation == generation {
                    this.copied_feedback = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn step_pdf_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let PreviewState::Ready(DecodedPreview::Pdf {
            pdf_bytes,
            pagination,
            ..
        }) = &mut self.state
        else {
            return;
        };
        let previous_requested = pagination.requested_page;
        let launch = pagination.step(delta);
        if pagination.requested_page == previous_requested {
            return;
        }
        let pdf_bytes = Arc::clone(pdf_bytes);
        cx.notify();
        if let Some((target, generation)) = launch {
            Self::launch_pdf_page_render(pdf_bytes, target, generation, cx);
        }
    }

    fn launch_pdf_page_render(
        pdf_bytes: Arc<Vec<u8>>,
        target: usize,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move { render_pdf_page_from_bytes(&pdf_bytes, target) })
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.preview.is_none() {
                    return;
                }
                let PreviewState::Ready(DecodedPreview::Pdf {
                    pdf_bytes,
                    pagination,
                    page_image: current,
                }) = &mut this.state
                else {
                    return;
                };
                match pagination.finish_render(target, generation, rendered.is_ok()) {
                    PdfRenderCompletion::Apply => match rendered {
                        Ok(page_image) => {
                            let previous = std::mem::replace(current, page_image);
                            cx.drop_image(previous, None);
                            cx.notify();
                        }
                        Err(message) => {
                            let previous_state =
                                std::mem::replace(&mut this.state, PreviewState::Error(message));
                            if let PreviewState::Ready(DecodedPreview::Pdf { page_image, .. }) =
                                previous_state
                            {
                                cx.drop_image(page_image, None);
                            }
                            cx.notify();
                        }
                    },
                    PdfRenderCompletion::Discard => {}
                    PdfRenderCompletion::DiscardAndRender {
                        page: next_page,
                        generation: next_generation,
                    } => {
                        let next_pdf = Arc::clone(pdf_bytes);
                        Self::launch_pdf_page_render(next_pdf, next_page, next_generation, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let mods = event.keystroke.modifiers;
        if key == "escape" || (mods.control && !mods.alt && !mods.shift && key == "w") {
            self.close_preview();
            window.remove_window();
            cx.stop_propagation();
            return;
        }
        if mods.control && !mods.alt && !mods.shift && key == "c" {
            self.copy_image(cx);
            cx.stop_propagation();
            return;
        }
        match key.as_str() {
            "left" | "pageup" | "k" => {
                self.step_pdf_page(-1, cx);
                cx.stop_propagation();
            }
            "right" | "pagedown" | "j" => {
                self.step_pdf_page(1, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Drop for FilePreviewWindowView {
    fn drop(&mut self) {
        self.close_preview();
    }
}

impl Focusable for FilePreviewWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for FilePreviewWindowView {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut actions = div().flex().items_center().gap_2();
        match &self.state {
            PreviewState::Ready(DecodedPreview::Image { .. }) => {
                let label = if self.copied_feedback {
                    "Copied"
                } else {
                    "Copy Image"
                };
                actions = actions.child(
                    div()
                        .id("preview-copy-image")
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(theme::CONTROL)
                        .hover(|el| el.bg(theme::CONTROL_HOVER))
                        .text_xs()
                        .text_color(theme::TEXT)
                        .cursor_pointer()
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_image(cx);
                        }))
                        .child(label),
                );
            }
            PreviewState::Ready(DecodedPreview::Pdf { pagination, .. })
                if pagination.page_count > 1 =>
            {
                let has_prev = pagination.requested_page > 0;
                let has_next = pagination.requested_page + 1 < pagination.page_count;
                let page_label = pagination.page_label();
                actions = actions
                    .child(
                        div()
                            .id("preview-pdf-prev")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(theme::CONTROL)
                            .when(has_prev, |el| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(theme::CONTROL_HOVER))
                                    .text_color(theme::TEXT)
                            })
                            .when(!has_prev, |el| el.text_color(theme::TEXT_DISABLED))
                            .text_xs()
                            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_pdf_page(-1, cx);
                            }))
                            .child("Previous"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child(page_label),
                    )
                    .child(
                        div()
                            .id("preview-pdf-next")
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .bg(theme::CONTROL)
                            .when(has_next, |el| {
                                el.cursor_pointer()
                                    .hover(|el| el.bg(theme::CONTROL_HOVER))
                                    .text_color(theme::TEXT)
                            })
                            .when(!has_next, |el| el.text_color(theme::TEXT_DISABLED))
                            .text_xs()
                            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_pdf_page(1, cx);
                            }))
                            .child("Next"),
                    );
            }
            _ => {}
        }

        let titlebar = div()
            .h(px(PREVIEW_TITLEBAR_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl_3()
            .bg(theme::PANEL)
            .border_b_1()
            .border_color(theme::LINE)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::TEXT)
                            .truncate()
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::TEXT_MUTED)
                            .truncate()
                            .child(self.subtitle.clone()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_2()
                    .child(actions)
                    .child(window_control(
                        "preview-window-close",
                        Icon::X,
                        WindowControlArea::Close,
                    )),
            );

        let body = match &self.state {
            PreviewState::Loading => div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme::TEXT_SECONDARY)
                .child("Loading…")
                .into_any_element(),
            PreviewState::Error(message) => div()
                .flex_1()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .child(
                    div()
                        .max_w(px(520.0))
                        .text_sm()
                        .text_color(theme::TEXT_SOFT)
                        .child(message.clone()),
                )
                .into_any_element(),
            PreviewState::Ready(DecodedPreview::Image {
                image,
                width,
                height,
                ..
            }) => {
                let image = Arc::clone(image);
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(image)
                                    .object_fit(ObjectFit::Contain)
                                    .max_w_full()
                                    .max_h_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(theme::TEXT_MUTED)
                            .child(format!("{width} × {height}")),
                    )
                    .into_any_element()
            }
            PreviewState::Ready(DecodedPreview::Pdf { page_image, .. }) => {
                let page_image = Arc::clone(page_image);
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(page_image)
                                    .object_fit(ObjectFit::Contain)
                                    .max_w_full()
                                    .max_h_full(),
                            ),
                    )
                    .into_any_element()
            }
            PreviewState::Ready(DecodedPreview::Text { content, truncated }) => {
                let mut container = div()
                    .id("preview-text-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .p_4()
                    .font_family(UI_MONOSPACE_FONT)
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(theme::TEXT)
                    .child(content.clone());
                if *truncated {
                    container = container.child(
                        div()
                            .mt_3()
                            .text_xs()
                            .text_color(theme::TEXT_MUTED)
                            .child("Showing first 512 KB."),
                    );
                }
                container.into_any_element()
            }
        };

        div()
            .id("file-preview-window")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .when(cfg!(target_os = "linux"), |el| el.font_family("Inter"))
            .bg(theme::CHROME)
            .border_1()
            .border_color(theme::OUTLINE)
            .text_color(theme::TEXT)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(titlebar)
            .child(body)
    }
}

/// Opens a dedicated native GPUI window showing `preview` and deletes the
/// private preview folder when the window closes.
pub(super) fn open_file_preview_window(
    preview: TerminalFilePreview,
    _parent: &Window,
    cx: &mut App,
) {
    let title = preview.title().to_owned();
    let bounds = Bounds::centered(
        None,
        size(px(PREVIEW_WINDOW_WIDTH), px(PREVIEW_WINDOW_HEIGHT)),
        cx,
    );
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_background: WindowBackgroundAppearance::Opaque,
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| FilePreviewWindowView::new(preview, window, cx));
            let closing_view = view.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = closing_view.update(cx, |this, _| {
                    this.close_preview();
                });
                true
            });
            view
        },
    )
    .detach_and_log_err(cx);
}

fn load_preview_from_path(path: &Path) -> Result<DecodedPreview, String> {
    let bytes = fs::read(path).map_err(|error| format!("Could not read preview copy: {error}"))?;
    decode_preview_bytes(bytes, path)
}

fn decode_preview_bytes(bytes: Vec<u8>, path: &Path) -> Result<DecodedPreview, String> {
    if is_pdf(&bytes, path) {
        return decode_pdf(bytes);
    }
    if let Some(format) = detect_raster_format(&bytes, path) {
        return decode_raster_image(&bytes, format);
    }
    if !bytes.contains(&0)
        && let Ok(text) = std::str::from_utf8(&bytes)
    {
        let truncated = text.len() > MAX_TEXT_PREVIEW_BYTES;
        let content = if truncated {
            let mut end = MAX_TEXT_PREVIEW_BYTES;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            text[..end].to_owned()
        } else {
            text.to_owned()
        };
        return Ok(DecodedPreview::Text { content, truncated });
    }
    Err("Ghosthub cannot preview this file type.".to_owned())
}

fn is_pdf(bytes: &[u8], path: &Path) -> bool {
    if bytes.starts_with(b"%PDF-") {
        return true;
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

fn detect_raster_format(bytes: &[u8], path: &Path) -> Option<image::ImageFormat> {
    if let Ok(format) = image::guess_format(bytes)
        && is_supported_raster(format)
    {
        return Some(format);
    }
    let ext = path.extension().and_then(|ext| ext.to_str())?;
    let format = image::ImageFormat::from_extension(ext)?;
    is_supported_raster(format).then_some(format)
}

const fn is_supported_raster(format: image::ImageFormat) -> bool {
    matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Bmp
            | image::ImageFormat::Tiff
    )
}

fn decode_raster_image(bytes: &[u8], format: image::ImageFormat) -> Result<DecodedPreview, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    reader.limits(limits.clone());

    let mut decoder = reader
        .into_decoder()
        .map_err(|_| "Ghosthub could not decode this image.".to_owned())?;
    let (decoded_w, decoded_h) = decoder.dimensions();
    limits
        .check_dimensions(decoded_w, decoded_h)
        .map_err(|_| "Image is too large to preview.".to_owned())?;
    let rgba_bytes = u64::from(decoded_w)
        .saturating_mul(u64::from(decoded_h))
        .saturating_mul(4);
    let required_bytes = decoder.total_bytes().max(rgba_bytes);
    limits
        .reserve(required_bytes)
        .map_err(|_| "Image is too large to preview.".to_owned())?;
    decoder
        .set_limits(limits)
        .map_err(|_| "Image is too large to preview.".to_owned())?;

    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut dynamic = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| "Ghosthub could not decode this image.".to_owned())?;
    dynamic.apply_orientation(orientation);

    let width = dynamic.width();
    let height = dynamic.height();
    let png_bytes = if format == image::ImageFormat::Png
        && orientation == image::metadata::Orientation::NoTransforms
    {
        bytes.to_vec()
    } else {
        let mut encoded = Vec::new();
        dynamic
            .write_to(&mut Cursor::new(&mut encoded), image::ImageFormat::Png)
            .map_err(|_| "Ghosthub could not prepare this image for copying.".to_owned())?;
        encoded
    };

    let mut rgba = dynamic.into_rgba8();
    rgba_to_straight_bgra(rgba.as_mut());
    let render_image = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));

    Ok(DecodedPreview::Image {
        image: render_image,
        png_bytes: Arc::new(png_bytes),
        width,
        height,
    })
}

fn decode_pdf(bytes: Vec<u8>) -> Result<DecodedPreview, String> {
    let pdf_bytes = Arc::new(bytes);
    let pdf = hayro::hayro_syntax::Pdf::new(Arc::clone(&pdf_bytes))
        .map_err(|_| "Ghosthub could not open this PDF.".to_owned())?;
    let page_count = pdf.pages().len();
    if page_count == 0 {
        return Err("This PDF has no pages.".to_owned());
    }
    let page_image = render_pdf_page(&pdf, 0)?;
    Ok(DecodedPreview::Pdf {
        pdf_bytes,
        pagination: PdfPageState::new(page_count),
        page_image,
    })
}

fn render_pdf_page_from_bytes(
    pdf_bytes: &Arc<Vec<u8>>,
    page_index: usize,
) -> Result<Arc<RenderImage>, String> {
    let pdf = hayro::hayro_syntax::Pdf::new(Arc::clone(pdf_bytes))
        .map_err(|_| "Ghosthub could not open this PDF.".to_owned())?;
    render_pdf_page(&pdf, page_index)
}

fn render_pdf_page(
    pdf: &hayro::hayro_syntax::Pdf,
    page_index: usize,
) -> Result<Arc<RenderImage>, String> {
    let page = pdf
        .pages()
        .get(page_index)
        .ok_or_else(|| "Requested PDF page does not exist.".to_owned())?;
    let (raw_w, raw_h) = page.render_dimensions();
    if !raw_w.is_finite() || !raw_h.is_finite() || raw_w <= 0.0 || raw_h <= 0.0 {
        return Err("PDF page has invalid dimensions.".to_owned());
    }
    let max_dim = raw_w.max(raw_h);
    let mut scale = (PDF_MAX_RASTER_EDGE / max_dim).min(PDF_TARGET_SCALE);
    if scale.is_finite() && scale > 0.0 && max_dim * scale > PDF_MAX_RASTER_EDGE {
        scale = f32::from_bits(scale.to_bits().saturating_sub(1));
    }
    let scaled_w = raw_w * scale;
    let scaled_h = raw_h * scale;
    if !scale.is_finite()
        || scale <= 0.0
        || !scaled_w.is_finite()
        || !scaled_h.is_finite()
        || scaled_w < 1.0
        || scaled_h < 1.0
        || scaled_w > PDF_MAX_RASTER_EDGE
        || scaled_h > PDF_MAX_RASTER_EDGE
    {
        return Err("PDF page dimensions cannot be previewed.".to_owned());
    }
    let cache = hayro::RenderCache::new();
    let pixmap = hayro::render(
        page,
        &cache,
        &hayro::hayro_interpret::InterpreterSettings::default(),
        &hayro::RenderSettings::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let width = u32::from(pixmap.width());
    let height = u32::from(pixmap.height());
    if width == 0 || height == 0 || width > PDF_MAX_RASTER_PIXELS || height > PDF_MAX_RASTER_PIXELS
    {
        return Err("PDF page rendered outside preview limits.".to_owned());
    }
    // Rendered onto an opaque white background, so alpha is 255 everywhere and
    // premultiplied RGBA equals straight RGBA before swapping to BGRA.
    let mut bgra = pixmap.data_as_u8_slice().to_vec();
    rgba_to_straight_bgra(&mut bgra);
    let buffer = image::RgbaImage::from_raw(width, height, bgra)
        .ok_or_else(|| "PDF page buffer size mismatch.".to_owned())?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

fn rgba_to_straight_bgra(pixels: &mut [u8]) {
    for chunk in pixels.as_chunks_mut::<4>().0 {
        chunk.swap(0, 2);
    }
}

/// Validates that an externally opened URL parses cleanly before handing it
/// to the system URL opener.
#[must_use]
pub(super) fn external_url_is_valid(url: &str) -> bool {
    url::Url::parse(url).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_png() -> Vec<u8> {
        let mut img = image::RgbaImage::new(16, 12);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = if x < 8 && y < 6 {
                image::Rgba([0x20, 0x60, 0xd0, 0xff])
            } else {
                image::Rgba([0xf0, 0xf4, 0xf8, 0xff])
            };
        }
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode png");
        out
    }

    fn synthetic_two_page_pdf() -> Vec<u8> {
        use std::fmt::Write as _;

        // Minimal valid 2-page PDF drawing colored rectangles on each page.
        let objects: [&str; 6] = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R >>\nendobj\n",
            "4 0 obj\n<< /Length 39 >>\nstream\n0.15 0.45 0.85 rg 20 20 160 80 re f\nendstream\nendobj\n",
            "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 6 0 R >>\nendobj\n",
            "6 0 obj\n<< /Length 39 >>\nstream\n0.85 0.30 0.15 rg 20 20 160 80 re f\nendstream\nendobj\n",
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for obj in objects {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref_offset = pdf.len();
        pdf.push_str("xref\n0 7\n0000000000 65535 f \n");
        for offset in offsets {
            let _ = writeln!(pdf, "{offset:010} 00000 n ");
        }
        let _ = write!(
            pdf,
            "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        );
        pdf.into_bytes()
    }

    #[test]
    fn decodes_png_into_bgra_render_image_and_preserves_png_bytes() {
        let png = synthetic_png();
        let decoded =
            decode_preview_bytes(png.clone(), Path::new("preview.png")).expect("decode png");
        let DecodedPreview::Image {
            image,
            png_bytes,
            width,
            height,
        } = decoded
        else {
            panic!("expected image preview");
        };
        assert_eq!((width, height), (16, 12));
        assert_eq!(*png_bytes, png);
        let raw = image.as_bytes(0).expect("bgra bytes");
        // Top-left pixel was RGB(0x20, 0x60, 0xd0) -> BGRA(0xd0, 0x60, 0x20, 0xff).
        assert_eq!(&raw[0..4], &[0xd0, 0x60, 0x20, 0xff]);
    }

    #[test]
    fn rasterizes_multi_page_pdf_and_distinguishes_pages() {
        let pdf = synthetic_two_page_pdf();
        let decoded = decode_preview_bytes(pdf, Path::new("preview.pdf")).expect("decode pdf");
        let DecodedPreview::Pdf {
            pdf_bytes,
            pagination,
            page_image,
        } = decoded
        else {
            panic!("expected pdf preview");
        };
        assert_eq!(pagination.displayed_page, 0);
        assert_eq!(pagination.requested_page, 0);
        assert_eq!(pagination.page_count, 2);
        let page1_bytes = page_image.as_bytes(0).expect("page 1 bytes");
        assert!(!page1_bytes.is_empty());

        let page2 = render_pdf_page_from_bytes(&pdf_bytes, 1).expect("render page 2");
        let page2_bytes = page2.as_bytes(0).expect("page 2 bytes");
        assert_eq!(page1_bytes.len(), page2_bytes.len());
        assert_ne!(
            page1_bytes, page2_bytes,
            "page 1 (blue) and page 2 (orange) must rasterize to distinct pixels"
        );
    }

    fn synthetic_three_page_pdf() -> Vec<u8> {
        use std::fmt::Write as _;

        let objects: [&str; 8] = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Contents 4 0 R >>\nendobj\n",
            "4 0 obj\n<< /Length 38 >>\nstream\n0.15 0.45 0.85 rg 10 10 100 60 re f\nendstream\nendobj\n",
            "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Contents 6 0 R >>\nendobj\n",
            "6 0 obj\n<< /Length 38 >>\nstream\n0.20 0.75 0.35 rg 10 10 100 60 re f\nendstream\nendobj\n",
            "7 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Contents 8 0 R >>\nendobj\n",
            "8 0 obj\n<< /Length 38 >>\nstream\n0.85 0.25 0.20 rg 10 10 100 60 re f\nendstream\nendobj\n",
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for obj in objects {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref_offset = pdf.len();
        pdf.push_str("xref\n0 9\n0000000000 65535 f \n");
        for offset in offsets {
            let _ = writeln!(pdf, "{offset:010} 00000 n ");
        }
        let _ = write!(
            pdf,
            "trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        );
        pdf.into_bytes()
    }

    #[test]
    fn pdf_pagination_coalesces_overlapping_next_next_and_next_prev_steps() {
        let pdf = synthetic_three_page_pdf();
        let decoded = decode_preview_bytes(pdf, Path::new("three.pdf")).expect("decode 3-page pdf");
        let DecodedPreview::Pdf {
            pdf_bytes,
            mut pagination,
            page_image,
        } = decoded
        else {
            panic!("expected pdf preview");
        };
        assert_eq!(pagination.page_count, 3);
        let page0_bytes = page_image.as_bytes(0).expect("page 0").to_vec();

        // Overlapping Next then Next: page 0 -> requested 1 -> requested 2 before
        // page 1 finishes rendering. Page 1's stale result must be discarded and
        // coalesced into a single render for page 2.
        assert_eq!(pagination.page_label(), "1 / 3");
        assert_eq!(pagination.step(1), Some((1, 1)));
        assert_eq!(pagination.requested_page, 1);
        assert_eq!(pagination.displayed_page, 0);
        assert_eq!(pagination.page_label(), "Loading 2 / 3…");

        assert_eq!(pagination.step(1), None);
        assert_eq!(pagination.requested_page, 2);
        assert_eq!(pagination.displayed_page, 0);
        assert_eq!(pagination.page_label(), "Loading 3 / 3…");

        // Stepping past the last page is a no-op.
        assert_eq!(pagination.step(1), None);
        assert_eq!(pagination.requested_page, 2);
        assert_eq!(pagination.page_label(), "Loading 3 / 3…");

        let page1_rendered = render_pdf_page_from_bytes(&pdf_bytes, 1).expect("render page 1");
        assert_eq!(
            pagination.finish_render(1, 1, true),
            PdfRenderCompletion::DiscardAndRender {
                page: 2,
                generation: 2,
            }
        );
        assert_eq!(pagination.displayed_page, 0);
        assert_eq!(pagination.page_label(), "Loading 3 / 3…");

        let page2_rendered = render_pdf_page_from_bytes(&pdf_bytes, 2).expect("render page 2");
        assert_eq!(
            pagination.finish_render(2, 2, true),
            PdfRenderCompletion::Apply
        );
        assert_eq!(pagination.displayed_page, 2);
        assert_eq!(pagination.requested_page, 2);
        assert_eq!(pagination.page_label(), "3 / 3");
        assert_ne!(
            page0_bytes,
            page2_rendered.as_bytes(0).expect("page 2"),
            "page 2 must differ from page 0"
        );
        assert_ne!(
            page1_rendered.as_bytes(0).expect("page 1"),
            page2_rendered.as_bytes(0).expect("page 2"),
            "page 2 must differ from discarded page 1"
        );

        // Overlapping Prev then Next back to the currently displayed page (2 -> 1 -> 2):
        // returning to page 2 advances generation without launching another render,
        // and the in-flight page 1 render is discarded when it completes.
        assert_eq!(pagination.step(-1), Some((1, 3)));
        assert_eq!(pagination.requested_page, 1);
        assert_eq!(pagination.page_label(), "Loading 2 / 3…");
        assert_eq!(pagination.step(1), None);
        assert_eq!(pagination.requested_page, 2);
        assert_eq!(pagination.displayed_page, 2);
        assert_eq!(pagination.page_label(), "3 / 3");
        assert_eq!(
            pagination.finish_render(1, 3, true),
            PdfRenderCompletion::Discard
        );
        assert_eq!(pagination.displayed_page, 2);
        assert_eq!(pagination.requested_page, 2);
        assert_eq!(pagination.page_label(), "3 / 3");

        // Same check for Next then Prev from page 0 -> 1 -> 0, plus discarding a
        // stale render error when a newer page is already requested.
        let mut fresh = PdfPageState::new(3);
        assert_eq!(fresh.step(1), Some((1, 1)));
        assert_eq!(fresh.step(-1), None);
        assert_eq!(
            fresh.finish_render(1, 1, true),
            PdfRenderCompletion::Discard
        );
        assert_eq!((fresh.displayed_page, fresh.requested_page), (0, 0));

        assert_eq!(fresh.step(1), Some((1, 3)));
        assert_eq!(fresh.step(1), None);
        assert_eq!(
            fresh.finish_render(1, 3, false),
            PdfRenderCompletion::DiscardAndRender {
                page: 2,
                generation: 4,
            }
        );
    }

    #[test]
    fn rejects_unsupported_binary_and_corrupt_pdf() {
        let binary = vec![0x00, 0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01];
        let error = decode_preview_bytes(binary, Path::new("preview.bin"))
            .err()
            .expect("binary should be rejected");
        assert!(error.contains("cannot preview"));

        let bad_pdf = b"%PDF-1.4\ncorrupt".to_vec();
        let error = decode_preview_bytes(bad_pdf, Path::new("preview.pdf"))
            .err()
            .expect("corrupt pdf should fail");
        assert!(error.contains("PDF"));
    }

    #[test]
    fn previews_utf8_text_and_marks_truncation() {
        let decoded = decode_preview_bytes(b"hello world\n".to_vec(), Path::new("preview.txt"))
            .expect("decode text");
        let DecodedPreview::Text { content, truncated } = decoded else {
            panic!("expected text preview");
        };
        assert_eq!(content, "hello world\n");
        assert!(!truncated);
    }

    fn synthetic_single_page_pdf(width_pt: u32, height_pt: u32) -> Vec<u8> {
        use std::fmt::Write as _;

        let page_obj = format!(
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt} {height_pt}] /Contents 4 0 R >>\nendobj\n"
        );
        let objects: [String; 4] = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
            page_obj,
            "4 0 obj\n<< /Length 33 >>\nstream\n0.2 0.5 0.8 rg 0 0 100 100 re f\nendstream\nendobj\n"
                .to_owned(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for obj in &objects {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref_offset = pdf.len();
        pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
        for offset in offsets {
            let _ = writeln!(pdf, "{offset:010} 00000 n ");
        }
        let _ = write!(
            pdf,
            "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        );
        pdf.into_bytes()
    }

    fn png_crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn push_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
        let len = u32::try_from(data.len()).expect("small chunk");
        out.extend_from_slice(&len.to_be_bytes());
        let crc_start = out.len();
        out.extend_from_slice(&chunk_type);
        out.extend_from_slice(data);
        let crc = png_crc32(&out[crc_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    fn synthetic_oversized_header_png(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::from(*b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_png_chunk(&mut png, *b"IHDR", &ihdr);
        push_png_chunk(
            &mut png,
            *b"IDAT",
            &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff],
        );
        push_png_chunk(&mut png, *b"IEND", &[]);
        png
    }

    #[test]
    fn rejects_small_png_whose_decoded_size_exceeds_memory_limit() {
        // 9000 x 9000 RGBA fits under the 16,384 px dimension limit, but its
        // 324 MB decoded buffer exceeds the 256 MB allocation cap.
        let png = synthetic_oversized_header_png(9_000, 9_000);
        assert!(png.len() < 128, "fixture should stay tiny on disk");
        let error = decode_preview_bytes(png, Path::new("huge.png"))
            .err()
            .expect("oversized decoded PNG must be rejected before decoding");
        assert!(
            error.contains("too large"),
            "expected memory-limit error, got: {error}"
        );
    }

    #[test]
    fn caps_oversized_pdf_page_within_max_raster_edge() {
        // 30,000 x 15,000 pt exceeds the old 0.1 minimum scale (which would have
        // rendered 3,000 x 1,500 px); removing the floor caps it at 2,400 x 1,200 px.
        let pdf = synthetic_single_page_pdf(30_000, 15_000);
        let decoded = decode_preview_bytes(pdf, Path::new("oversized.pdf"))
            .expect("oversized PDF should scale down cleanly");
        let DecodedPreview::Pdf { page_image, .. } = decoded else {
            panic!("expected pdf preview");
        };
        let size = page_image.size(0);
        assert!(
            size.width.0 <= 2_400 && size.height.0 <= 2_400,
            "rendered PDF page must stay within 2400 px on both edges, got {size:?}"
        );
        assert_eq!((size.width.0, size.height.0), (2_400, 1_200));

        // Extreme aspect ratio that scales below 1 px on the short edge fails cleanly.
        let skinny = synthetic_single_page_pdf(30_000, 5);
        let error = decode_preview_bytes(skinny, Path::new("skinny.pdf"))
            .err()
            .expect("degenerate scaled PDF page should fail cleanly");
        assert!(error.contains("dimensions"), "unexpected error: {error}");
    }

    #[test]
    fn external_url_validation_accepts_well_formed_urls_and_rejects_malformed() {
        assert!(external_url_is_valid("https://example.com/docs?q=1"));
        assert!(external_url_is_valid("mailto:user-a@example.com"));
        assert!(!external_url_is_valid("not a url"));
        assert!(!external_url_is_valid("https://"));
    }
}
