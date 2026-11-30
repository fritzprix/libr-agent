//! Engine-level webview screenshot for the E2E control plane (#3124).
//!
//! `xcap` captures the OS window through the compositor, which on headless
//! Xvfb or Wayland sessions can answer with a stale or black frame. This
//! module instead asks the webview engine itself for a snapshot — WebKitGTK
//! `snapshot` on Linux, WebView2 `CapturePreview` on Windows, WKWebView
//! `takeSnapshotWithConfiguration` on macOS — one code path per OS, with no
//! host/compositor/engine-version detection. The snapshot contains the
//! webview content only (no title bar), which is what E2E clients compare.
//!
//! Every engine snapshot API is asynchronous and calls back on the UI
//! thread, so the request is marshalled in with `with_webview` (which runs
//! on the app event loop) and the answer is awaited over a channel with a
//! bounded timeout; a wedged event loop surfaces as a timeout error instead
//! of hanging the HTTP handler.

use std::sync::mpsc::Sender;
use std::time::Duration;

use tauri::webview::PlatformWebview;
use tauri::WebviewWindow;
// `read_stream_png` takes an `IStream` outside `platform_snapshot`, so the
// type must be visible at module level on Windows.
#[cfg(windows)]
use windows::Win32::System::Com::IStream;

/// Await the engine snapshot callback; a UI thread that never answers
/// (wedged event loop, destroyed window) must fail with a timeout, not hang.
pub(crate) fn await_snapshot(
    rx: std::sync::mpsc::Receiver<Result<Vec<u8>, String>>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    rx.recv_timeout(timeout)
        .map_err(|e| format!("webview engine snapshot did not complete: {e}"))?
}

/// Decode the snapshot's PNG header so the response carries real pixel
/// dimensions regardless of which engine produced the bytes.
pub(crate) fn png_dimensions(png: &[u8]) -> Result<(u32, u32), String> {
    let decoder = image::codecs::png::PngDecoder::new(std::io::Cursor::new(png))
        .map_err(|e| format!("snapshot is not a valid PNG: {e}"))?;
    use image::ImageDecoder;
    let (width, height) = decoder.dimensions();
    Ok((width, height))
}

/// Request a PNG of this window's webview content from the UI thread and
/// wait (bounded) for the engine callback off the async runtime.
pub async fn capture_webview_png(
    window: &WebviewWindow,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    // `with_webview` marshals into the app event loop, so the engine call
    // runs on the UI thread where its native handles are live.
    window
        .with_webview(move |webview| platform_snapshot(webview, tx))
        .map_err(|e| format!("could not reach the webview from the UI thread: {e}"))?;
    tokio::task::spawn_blocking(move || await_snapshot(rx, timeout))
        .await
        .map_err(|e| format!("snapshot wait task failed: {e}"))?
}

/// Linux: WebKitGTK's own `webkit_web_view_snapshot` of the visible region.
#[cfg(target_os = "linux")]
fn platform_snapshot(webview: PlatformWebview, tx: Sender<Result<Vec<u8>, String>>) {
    use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt};

    let web_view = webview.inner();
    web_view.snapshot(
        SnapshotRegion::Visible,
        SnapshotOptions::NONE,
        None::<&webkit2gtk::gio::Cancellable>,
        move |result| {
            let out = match result {
                Ok(surface) => {
                    let mut png = Vec::new();
                    surface
                        .write_to_png(&mut png)
                        .map(|()| png)
                        .map_err(|e| format!("WebKitGTK PNG encode failed: {e}"))
                }
                Err(e) => Err(format!("WebKitGTK snapshot failed: {e}")),
            };
            let _ = tx.send(out);
        },
    );
}

/// Windows: WebView2 `ICoreWebView2::CapturePreview` into an in-memory
/// `IStream`, drained on the engine's completion callback.
#[cfg(windows)]
fn platform_snapshot(webview: PlatformWebview, tx: Sender<Result<Vec<u8>, String>>) {
    // `CapturePreviewCompletedHandler` is re-exported at the webview2_com
    // crate root in the locked 0.38.2; the nested Win32 path does not
    // declare it (round-2 review G2.1).
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;

    let started = (|| -> windows::core::Result<()> {
        let core = unsafe { webview.controller().CoreWebView2() }?;
        let stream: IStream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }?;
        // `CapturePreview` takes the stream reference while the completion
        // handler must also hold it; the COM clone shares the same stream
        // object via AddRef. The handler gets its own `Sender` clone.
        let handler_stream = stream.clone();
        let handler_tx = tx.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |completion| {
            let out = completion
                .map_err(|e| format!("WebView2 CapturePreview failed: {e}"))
                .and_then(|()| read_stream_png(&handler_stream));
            let _ = handler_tx.send(out);
            Ok(())
        }));
        unsafe {
            core.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }?;
        Ok(())
    })();
    if let Err(e) = started {
        let _ = tx.send(Err(format!("WebView2 snapshot could not start: {e}")));
    }
}

#[cfg(windows)]
fn read_stream_png(stream: &IStream) -> Result<Vec<u8>, String> {
    use windows::Win32::System::Com::STREAM_SEEK_SET;

    // `CapturePreview` wrote the PNG up to the stream's current end; reading
    // from there would return the empty tail, so rewind to the start first.
    unsafe { stream.Seek(0, STREAM_SEEK_SET, None) }
        .map_err(|e| format!("WebView2 preview stream rewind failed: {e}"))?;
    let mut png = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut read = 0u32;
        unsafe {
            stream.Read(
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                Some(&mut read),
            )
        }
        .ok()
        .map_err(|e| format!("WebView2 preview stream read failed: {e}"))?;
        if read == 0 {
            break;
        }
        png.extend_from_slice(&chunk[..read as usize]);
    }
    if png.is_empty() {
        return Err("WebView2 returned an empty preview stream".to_string());
    }
    Ok(png)
}

/// macOS: WKWebView `takeSnapshotWithConfiguration:completionHandler:` with
/// a nil configuration (the webview's visible content), then NSImage →
/// NSBitmapImageRep → PNG data.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn platform_snapshot(webview: PlatformWebview, tx: Sender<Result<Vec<u8>, String>>) {
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSError;
    use objc2_web_kit::WKWebView;

    let ptr = webview.inner();
    if ptr.is_null() {
        let _ = tx.send(Err("WKWebView handle is null".to_string()));
        return;
    }
    // `with_webview` guarantees the main thread, where the handle is live.
    let web_view: &WKWebView = unsafe { &*(ptr as *const WKWebView) };
    let block = block2::RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let out = unsafe {
            if let Some(image) = image.as_ref() {
                nsimage_to_png(image).map_err(|e| format!("WKWebView PNG encode failed: {e}"))
            } else if let Some(error) = error.as_ref() {
                Err(format!(
                    "WKWebView snapshot failed: {}",
                    error.localizedDescription()
                ))
            } else {
                Err("WKWebView snapshot returned no image".to_string())
            }
        };
        let _ = tx.send(out);
    });
    // A nil configuration snapshots the webview's visible content.
    unsafe { web_view.takeSnapshotWithConfiguration_completionHandler(None, &block) };
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn nsimage_to_png(image: &objc2_app_kit::NSImage) -> Result<Vec<u8>, String> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let tiff = image
        .TIFFRepresentation()
        .ok_or_else(|| "WKWebView snapshot has no TIFF representation".to_string())?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)
        .ok_or_else(|| "cannot decode snapshot TIFF".to_string())?;
    // `representationUsingType:properties:` accepts an empty property dict
    // for the default PNG encoding.
    let properties = NSDictionary::dictionary();
    let png =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }
            .ok_or_else(|| "cannot encode snapshot as PNG".to_string())?;
    Ok(png.to_vec())
}

/// Apply Tauri-reported outer geometry to the facts of this process's own
/// windows (#3124): xcap's own-window rect can be wrong or missing under
/// some compositors, while the windowing layer reports it exactly. Foreign
/// windows keep their xcap geometry untouched. When xcap did not enumerate
/// this process's window at all (Windows always skips it; Wayland may miss
/// it), synthesize it at the front of the list: the caller has already
/// verified the instance window holds focus, and a focused window sits above
/// normal windows. Known limitation: a foreign always-on-top window that
/// covers the target point while the instance window is focused is treated
/// as below the own window, so occlusion by such windows is not detected.
pub(crate) fn apply_own_window_rect(
    mut facts: Vec<crate::server::e2e_control::ui_plan::ZOrderedWindowFact>,
    own_pid: u32,
    own_rect: (i32, i32, u32, u32),
) -> Vec<crate::server::e2e_control::ui_plan::ZOrderedWindowFact> {
    let (x, y, width, height) = own_rect;
    let mut found = false;
    for fact in &mut facts {
        if fact.pid == own_pid {
            fact.x = x;
            fact.y = y;
            fact.width = width;
            fact.height = height;
            found = true;
        }
    }
    if !found {
        facts.insert(
            0,
            crate::server::e2e_control::ui_plan::ZOrderedWindowFact {
                id: 0,
                pid: own_pid,
                minimized: false,
                x,
                y,
                width,
                height,
            },
        );
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::e2e_control::ui_plan::ZOrderedWindowFact;
    use std::sync::mpsc::channel;

    #[test]
    fn png_header_dimensions_are_decoded() {
        let mut png = Vec::new();
        {
            use image::{ExtendedColorType, ImageEncoder};
            let pixels: Vec<u8> = vec![0u8; 3 * 2 * 4];
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(&pixels, 3, 2, ExtendedColorType::Rgba8)
                .unwrap();
        }
        assert!(!png.is_empty());
        assert_eq!(png_dimensions(&png), Ok((3, 2)));
    }

    #[test]
    fn non_png_bytes_are_rejected() {
        assert!(png_dimensions(b"not a png").is_err());
    }

    #[test]
    fn snapshot_wait_times_out_when_the_ui_thread_never_answers() {
        let (tx, rx) = channel();
        // Keep the sender alive so the channel cannot close and `recv` must
        // expire on the timeout instead of disconnecting.
        std::mem::forget(tx);
        let error = await_snapshot(rx, Duration::from_millis(20)).unwrap_err();
        assert!(error.contains("did not complete"), "{error}");
    }

    #[test]
    fn own_window_rect_replaces_xcap_geometry_and_prepends_when_missing() {
        let facts = vec![
            ZOrderedWindowFact {
                id: 1,
                pid: 100,
                minimized: false,
                x: 0,
                y: 0,
                width: 10,
                height: 10,
            },
            ZOrderedWindowFact {
                id: 2,
                pid: 42,
                minimized: false,
                x: 5,
                y: 5,
                width: 1,
                height: 1,
            },
        ];
        let fixed = apply_own_window_rect(facts, 42, (100, 200, 800, 600));
        let own = fixed.iter().find(|f| f.pid == 42).unwrap();
        assert_eq!((own.x, own.y, own.width, own.height), (100, 200, 800, 600));
        assert_eq!(fixed[0].width, 10, "foreign geometry untouched");

        let missing = apply_own_window_rect(vec![], 42, (1, 2, 3, 4));
        assert_eq!(missing.len(), 1);
        assert_eq!((missing[0].pid, missing[0].width), (42, 3));
    }

    /// G1.2 (#3124): on Windows xcap always skips the current process, so the
    /// own fact is always synthesized. It must sit at the front, otherwise a
    /// foreign window that merely covers the point — even one behind the
    /// focused instance window — made `verify_window_input_safety` answer 409.
    #[test]
    fn synthesized_own_fact_beats_a_foreign_window_behind_the_instance() {
        // A foreign window covering everything (e.g. the desktop or a
        // background window), enumerated front-to-back without our own pid.
        let facts = vec![ZOrderedWindowFact {
            id: 7,
            pid: 999,
            minimized: false,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        let facts = apply_own_window_rect(facts, 42, (100, 100, 800, 600));
        // The own window is first, so the safety check sees it as topmost.
        assert_eq!(facts[0].pid, 42);
        let point = (400, 400);
        crate::server::e2e_control::ui_plan::verify_window_input_safety(
            true,
            &facts,
            42,
            Some(point),
        )
        .expect("focused own window at the front must accept the point");
    }

    /// G1.1 (#3124): `CapturePreview` leaves the `IStream` position at the
    /// end of the written PNG; `read_stream_png` must rewind, or the read
    /// would return the empty-tail error.
    #[cfg(windows)]
    #[test]
    fn read_stream_png_rewinds_a_freshly_written_stream() {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;

        let png_bytes: Vec<u8> = (0..40_000u32).map(|i| (i % 256) as u8).collect();
        let stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }.unwrap();
        unsafe {
            stream
                .Write(png_bytes.as_ptr().cast(), png_bytes.len() as u32, None)
                .ok()
        }
        .unwrap();
        let read = read_stream_png(&stream).unwrap();
        assert_eq!(read, png_bytes, "must read from the stream start");
    }
}
