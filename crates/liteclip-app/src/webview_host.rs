use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use wry::{DragDropEvent, WebContext, WebView, WebViewBuilder};

use crate::backend::UserEvent;

pub const UI_INDEX_HTML: &str = include_str!("../ui/index.html");
pub const UI_APP_CSS: &str = include_str!("../ui/app.css");
pub const UI_APP_JS: &str = include_str!("../ui/app.js");
pub const UI_SOCIAL_JS: &str = include_str!("../ui/social.js");

/// Writes the embedded UI bundle into `%LOCALAPPDATA%\LiteClip\ui` so WebView2 can serve it
/// via native `SetVirtualHostNameToFolderMapping("app.liteclip", ...)` with zero external files.
pub fn extract_ui_bundle() -> Result<PathBuf> {
    let ui_dir = liteclip_core::Config::local_dir().join("ui");
    std::fs::create_dir_all(&ui_dir).context("create ui bundle directory")?;

    write_if_changed(&ui_dir.join("index.html"), UI_INDEX_HTML.as_bytes())?;
    write_if_changed(&ui_dir.join("app.css"), UI_APP_CSS.as_bytes())?;
    write_if_changed(&ui_dir.join("app.js"), UI_APP_JS.as_bytes())?;
    write_if_changed(&ui_dir.join("social.js"), UI_SOCIAL_JS.as_bytes())?;
    Ok(ui_dir)
}

fn write_if_changed(path: &Path, data: &[u8]) -> Result<()> {
    if let Ok(existing) = std::fs::read(path)
        && existing == data
    {
        return Ok(());
    }
    std::fs::write(path, data).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Builds a hardened native WebView2 instance attached to `window`, maps the four virtual hosts
/// (`app.liteclip`, `clips.liteclip`, `thumbs.liteclip`, `preview.liteclip`), hooks fullscreen,
/// and navigates to `https://app.liteclip/index.html`.
pub fn build_webview(
    window: &Window,
    web_context: &mut WebContext,
    ui_dir: &Path,
    clips_dir: &Path,
    thumbs_dir: &Path,
    preview_dir: &Path,
    start_view: Option<&str>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<WebView> {
    let _ = std::fs::create_dir_all(clips_dir);
    let _ = std::fs::create_dir_all(thumbs_dir);
    let _ = std::fs::create_dir_all(preview_dir);

    let init_script = r#"
(function() {
  window.__lcQueue = window.__lcQueue || [];
  window.__lcDispatch = window.__lcDispatch || function(msg) {
    if (window.__lcOnHostMessage) {
      window.__lcOnHostMessage(msg);
    } else {
      window.__lcQueue.push(msg);
    }
  };
})();
"#;

    let ipc_proxy = proxy.clone();
    let dnd_proxy = proxy.clone();

    #[allow(unused_mut)]
    let mut builder = WebViewBuilder::new_with_web_context(web_context)
        .with_background_color((14, 15, 18, 255))
        .with_autoplay(true)
        .with_devtools(cfg!(debug_assertions))
        .with_initialization_script(init_script)
        .with_ipc_handler(move |req| {
            let body = req.into_body();
            let _ = ipc_proxy.send_event(UserEvent::IpcMessage(body));
        })
        .with_drag_drop_handler(move |event| {
            if let DragDropEvent::Drop { paths, .. } = event
                && !paths.is_empty()
            {
                let _ = dnd_proxy.send_event(UserEvent::DroppedFiles(paths));
            }
            false
        })
        .with_navigation_handler(|uri| {
            if uri.starts_with("https://app.liteclip/") || uri == "about:blank" {
                return true;
            }
            if uri.starts_with("https://")
                || uri.starts_with("http://")
                || uri.starts_with("ms-windows-store://pdp/")
            {
                let _ = open::that(&uri);
            }
            false
        })
        .with_new_window_req_handler(|uri, _| {
            if uri.starts_with("https://")
                || uri.starts_with("http://")
                || uri.starts_with("ms-windows-store://pdp/")
            {
                let _ = open::that(&uri);
            }
            wry::NewWindowResponse::Deny
        });

    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        builder = builder
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --autoplay-policy=no-user-gesture-required \
                 --enable-blink-features=AudioVideoTracks",
            )
            .with_default_context_menus(false)
            .with_browser_accelerator_keys(cfg!(debug_assertions))
            .with_theme(wry::Theme::Dark);
    }

    let webview = builder
        .build(window)
        .map_err(|e| anyhow::anyhow!("WebView2 build failed: {e}"))?;

    #[cfg(windows)]
    configure_windows_webview2(
        &webview,
        ui_dir,
        clips_dir,
        thumbs_dir,
        preview_dir,
        proxy,
    )?;

    let url = match start_view {
        Some(v) if !v.is_empty() => format!("https://app.liteclip/index.html#{v}"),
        _ => "https://app.liteclip/index.html".to_string(),
    };
    webview
        .load_url(&url)
        .map_err(|e| anyhow::anyhow!("WebView2 load_url failed: {e}"))?;

    Ok(webview)
}

#[cfg(windows)]
fn configure_windows_webview2(
    webview: &WebView,
    ui_dir: &Path,
    clips_dir: &Path,
    thumbs_dir: &Path,
    preview_dir: &Path,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<()> {
    use webview2_com::ContainsFullScreenElementChangedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW, ICoreWebView2_3, ICoreWebView2Settings4,
        ICoreWebView2Settings5,
    };
    use windows_core::{BOOL, HSTRING, Interface};
    use wry::WebViewExtWindows;

    let controller = webview.controller();
    let core = unsafe { controller.CoreWebView2() }.context("CoreWebView2")?;

    // Harden browser chrome & disable Edge password/autofill prompts (1:1 with LibraryWindow.cs).
    if let Ok(settings) = unsafe { core.Settings() } {
        unsafe {
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetIsZoomControlEnabled(false);
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
                let _ = s4.SetIsGeneralAutofillEnabled(false);
            }
            if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
                let _ = s5.SetIsPinchZoomEnabled(false);
            }
        }
    }

    // Native C++ virtual hosts: instant hardware GPU video streaming + Range seeking + zero CORS issues.
    let core3: ICoreWebView2_3 = core.cast().context("cast ICoreWebView2_3")?;
    for (host, folder) in [
        ("app.liteclip", ui_dir),
        ("clips.liteclip", clips_dir),
        ("thumbs.liteclip", thumbs_dir),
        ("preview.liteclip", preview_dir),
    ] {
        let host_h = HSTRING::from(host);
        let path_h = HSTRING::from(folder.as_os_str());
        unsafe {
            core3
                .SetVirtualHostNameToFolderMapping(
                    &host_h,
                    &path_h,
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                )
                .with_context(|| format!("map virtual host {host}"))?;
        }
    }

    // Hook HTML5 video fullscreen button (F / double-click) to toggle window borderless fullscreen.
    let fs_handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(
        move |sender, _| {
            if let Some(wv) = sender {
                let mut is_fs = BOOL(0);
                if unsafe { wv.ContainsFullScreenElement(&mut is_fs) }.is_ok() {
                    let _ = proxy.send_event(UserEvent::SetFullscreen(is_fs.as_bool()));
                }
            }
            Ok(())
        },
    ));
    let mut token = 0i64;
    unsafe {
        let _ = core.add_ContainsFullScreenElementChanged(&fs_handler, &mut token);
    }

    Ok(())
}

/// Updates the `clips.liteclip` virtual host mapping whenever the user changes their Clips folder.
pub fn remap_clips_folder(webview: &WebView, clips_dir: &Path) {
    let _ = std::fs::create_dir_all(clips_dir);
    #[cfg(windows)]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW, ICoreWebView2_3,
        };
        use windows_core::{HSTRING, Interface};
        use wry::WebViewExtWindows;

        let controller = webview.controller();
        if let Ok(core) = unsafe { controller.CoreWebView2() }
            && let Ok(core3) = core.cast::<ICoreWebView2_3>()
        {
            let host_h = HSTRING::from("clips.liteclip");
            let path_h = HSTRING::from(clips_dir.as_os_str());
            unsafe {
                let _ = core3.ClearVirtualHostNameToFolderMapping(&host_h);
                let _ = core3.SetVirtualHostNameToFolderMapping(
                    &host_h,
                    &path_h,
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                );
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (webview, clips_dir);
    }
}
