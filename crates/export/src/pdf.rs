use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

use crate::{ExportSource, ExportStyle, MARGIN_PT, temp_path_beside};

pub const WORKER_ARG: &str = "--export-pdf-worker";

const ERROR_PREFIX: &str = "moonlit-export-error: ";

const TIMEOUT: Duration = Duration::from_secs(120);

pub fn export(
    source: &ExportSource,
    style: &ExportStyle,
    path: &Path,
    executable: &Path,
) -> Result<()> {
    let html = crate::render_html(source, style);
    let temp = temp_path_beside(path)?;
    // EXTERNAL(appkit): Pre-creating the target file fails fast instead of letting AppKit raise an unseen alert.
    std::fs::File::create(&temp)
        .with_context(|| format!("couldn’t write to {}", folder_of(path).display()))?;
    let result = run_worker_process(executable, html, style.paper, &temp)
        .and_then(|()| check_pdf(&temp))
        .and_then(|()| {
            std::fs::rename(&temp, path)
                .with_context(|| format!("couldn’t write {}", path.display()))
        });
    if result.is_err() {
        std::fs::remove_file(&temp).ok();
    }
    result
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn run_worker_process(
    executable: &Path,
    html: String,
    paper: (f32, f32),
    output: &Path,
) -> Result<()> {
    let mut child = Command::new(executable)
        .arg(WORKER_ARG)
        .arg(output)
        .arg(paper.0.to_string())
        .arg(paper.1.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("couldn’t start the PDF exporter")?;

    // EXTERNAL(posix): Drain stderr and feed stdin on separate threads to avoid OS pipe buffer deadlocks.
    let mut stderr = child.stderr.take().context("no worker stderr")?;
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        stderr.read_to_string(&mut text).ok();
        text
    });
    let mut stdin = child.stdin.take().context("no worker stdin")?;
    let written = std::thread::spawn(move || stdin.write_all(html.as_bytes()));

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            bail!("laying out the PDF took too long");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        // EXTERNAL(webkit): WebKit writes diagnostic lines to stderr; filter for our prefix.
        let message = errors
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(ERROR_PREFIX));
        match message {
            Some(message) => bail!("{}", message.trim()),
            None => bail!("the PDF exporter stopped unexpectedly ({status})"),
        }
    }
    match written.join() {
        Ok(Ok(())) => Ok(()),
        _ => bail!("couldn’t send the document to the PDF exporter"),
    }
}

fn check_pdf(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path).context("the PDF exporter wrote no file")?;
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    let complete = bytes.starts_with(b"%PDF-") && tail.windows(5).any(|window| window == b"%%EOF");
    if !complete {
        bail!("the PDF exporter wrote an incomplete file");
    }
    Ok(())
}

pub fn run_worker_if_requested() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first()? != WORKER_ARG {
        return None;
    }
    Some(match worker(&args[1..]) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{ERROR_PREFIX}{error:#}");
            1
        }
    })
}

fn worker(args: &[OsString]) -> Result<()> {
    let [output, width, height] = args else {
        bail!("the PDF exporter was started with the wrong arguments");
    };
    let parse = |value: &OsString| -> Result<f64> {
        let value: f64 = value
            .to_str()
            .and_then(|value| value.parse().ok())
            .context("the PDF exporter was given an invalid paper size")?;
        if !(144. ..=14400.).contains(&value) {
            bail!("the PDF exporter was given an invalid paper size");
        }
        Ok(value)
    };
    let paper = (parse(width)?, parse(height)?);
    let mut html = Vec::new();
    std::io::stdin()
        .read_to_end(&mut html)
        .context("couldn’t read the document")?;
    macos::print_html_to_pdf(&html, paper, Path::new(output))
}

pub fn default_paper() -> Option<(f32, f32)> {
    macos::default_paper()
}

mod macos {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::path::Path;
    use std::time::Instant;

    use anyhow::{Context as _, Result, anyhow, bail};
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol};
    use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSApplication, NSApplicationActivationPolicy,
        NSBackingStoreType, NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob,
        NSPrintingPaginationMode, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSBundle, NSDate, NSDefaultRunLoopMode, NSError, NSPoint, NSRect, NSRunLoop, NSSize,
        NSString, NSURL,
    };

    use super::{MARGIN_PT, TIMEOUT};

    pub(super) fn default_paper() -> Option<(f32, f32)> {
        MainThreadMarker::new()?;
        let size = NSPrintInfo::sharedPrintInfo().paperSize();
        (size.width >= 144. && size.height >= 144.)
            .then_some((size.width as f32, size.height as f32))
    }

    #[derive(Default)]
    struct Progress {
        loaded: Option<Result<(), String>>,
        printed: Option<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MoonlitPdfNavigationDelegate"]
        #[ivars = RefCell<Progress>]
        struct NavigationDelegate;

        impl NavigationDelegate {
            #[unsafe(method(printOperationDidRun:success:contextInfo:))]
            fn print_operation_did_run(
                &self,
                _: &NSPrintOperation,
                success: Bool,
                _: *mut c_void,
            ) {
                self.ivars().borrow_mut().printed = Some(success.as_bool());
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn did_finish(&self, _: &AnyObject, _: Option<&AnyObject>) {
                self.finish(Ok(()));
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(&self, _: &AnyObject, _: Option<&AnyObject>, error: &NSError) {
                self.finish(Err(error.localizedDescription().to_string()));
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _: &AnyObject,
                _: Option<&AnyObject>,
                error: &NSError,
            ) {
                self.finish(Err(error.localizedDescription().to_string()));
            }

            #[unsafe(method(webViewWebContentProcessDidTerminate:))]
            fn content_process_terminated(&self, _: &AnyObject) {
                self.finish(Err("WebKit stopped while laying out the document".into()));
            }
        }

        unsafe impl NSObjectProtocol for NavigationDelegate {}
    );

    impl NavigationDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(RefCell::new(Progress::default()));
            unsafe { msg_send![super(this), init] }
        }

        fn finish(&self, result: Result<(), String>) {
            self.ivars().borrow_mut().loaded.get_or_insert(result);
        }

        fn loaded(&self) -> Option<Result<(), String>> {
            self.ivars().borrow().loaded.clone()
        }

        fn printed(&self) -> Option<bool> {
            self.ivars().borrow().printed
        }
    }

    fn load_webkit() -> Result<(&'static AnyClass, &'static AnyClass)> {
        let path = NSString::from_str("/System/Library/Frameworks/WebKit.framework");
        let bundle = NSBundle::bundleWithPath(&path).context("WebKit framework not found")?;
        // SAFETY: system framework path; loading registers WKWebView classes.
        if !unsafe { bundle.load() } {
            bail!("couldn’t load WebKit");
        }
        let config_class =
            AnyClass::get(c"WKWebViewConfiguration").context("WKWebViewConfiguration not found")?;
        let web_view_class = AnyClass::get(c"WKWebView").context("WKWebView not found")?;
        Ok((config_class, web_view_class))
    }

    pub(super) fn print_html_to_pdf(html: &[u8], paper: (f64, f64), output: &Path) -> Result<()> {
        let mtm =
            MainThreadMarker::new().context("the PDF exporter must run on the main thread")?;
        let html = std::str::from_utf8(html).context("the document isn’t valid UTF-8")?;
        let (config_class, web_view_class) = load_webkit()?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        app.setAppearance(
            NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }).as_deref(),
        );

        let margin = MARGIN_PT as f64;
        let page = NSSize::new(paper.0 - 2. * margin, paper.1 - 2. * margin);
        let frame = NSRect::new(NSPoint::new(0., 0.), page);
        // SAFETY: `WKWebViewConfiguration` and `WKWebView` are loaded from
        // system WebKit and invoked on the main thread per their Objective-C
        // signatures.
        let configuration: Retained<AnyObject> = unsafe { msg_send![config_class, new] };
        let preferences: Retained<AnyObject> = unsafe { msg_send![&configuration, preferences] };
        // EXTERNAL(webkit): `setShouldPrintBackgrounds:` was added in macOS 13.3.
        let responds: Bool = unsafe {
            msg_send![&preferences, respondsToSelector: sel!(setShouldPrintBackgrounds:)]
        };
        if responds.as_bool() {
            unsafe {
                let _: () = msg_send![&preferences, setShouldPrintBackgrounds: Bool::YES];
            }
        }
        let web_view: Retained<NSView> = unsafe {
            let alloc: Allocated<NSView> = msg_send![web_view_class, alloc];
            msg_send![alloc, initWithFrame: frame, configuration: &*configuration]
        };
        let delegate = NavigationDelegate::new(mtm);
        unsafe {
            let _: () = msg_send![&web_view, setNavigationDelegate: Some(&*delegate)];
        }
        // EXTERNAL(appkit): NSPrintOperation requires an NSWindow host even when never shown.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(&web_view));

        let html_str = NSString::from_str(html);
        let base_url: Option<&NSURL> = None;
        unsafe {
            let _: *mut AnyObject =
                msg_send![&web_view, loadHTMLString: &*html_str, baseURL: base_url];
        }
        let deadline = Instant::now() + TIMEOUT;
        run_until(deadline, || delegate.loaded())
            .context("loading the document took too long")?
            .map_err(|error| anyhow!("couldn’t lay out the document: {error}"))?;

        let info = NSPrintInfo::new();
        info.setPaperSize(NSSize::new(paper.0, paper.1));
        info.setTopMargin(margin);
        info.setBottomMargin(margin);
        info.setLeftMargin(margin);
        info.setRightMargin(margin);
        info.setHorizontalPagination(NSPrintingPaginationMode::Fit);
        info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
        info.setHorizontallyCentered(false);
        info.setVerticallyCentered(false);
        info.setJobDisposition(unsafe { NSPrintSaveJob });
        let url = NSURL::fileURLWithPath(&NSString::from_str(&output.to_string_lossy()));
        unsafe { info.dictionary().insert(NSPrintJobSavingURL, &*url) };

        let operation: Retained<NSPrintOperation> =
            unsafe { msg_send![&web_view, printOperationWithPrintInfo: &*info] };
        operation.setShowsPrintPanel(false);
        operation.setShowsProgressPanel(false);
        // EXTERNAL(webkit): WKWebView print layout is asynchronous so synchronous `runOperation` never finishes.
        unsafe {
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                &window,
                Some(&delegate),
                Some(sel!(printOperationDidRun:success:contextInfo:)),
                std::ptr::null_mut(),
            )
        };
        let printed = run_until(deadline, || delegate.printed())
            .context("laying out the PDF took too long")?;
        if !printed {
            bail!("couldn’t write the PDF");
        }
        Ok(())
    }

    fn run_until<T>(deadline: Instant, mut done: impl FnMut() -> Option<T>) -> Option<T> {
        let run_loop = NSRunLoop::currentRunLoop();
        loop {
            if let Some(value) = done() {
                return Some(value);
            }
            if Instant::now() > deadline {
                return None;
            }
            let until = NSDate::dateWithTimeIntervalSinceNow(0.05);
            unsafe { run_loop.runMode_beforeDate(NSDefaultRunLoopMode, &until) };
        }
    }
}

pub fn current_executable() -> Result<PathBuf> {
    std::env::current_exe().context("couldn’t locate Moonlit to start the PDF exporter")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn export_with(executable: &str) -> (Result<()>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let source = ExportSource {
            markdown: "# Hi",
            title: "Hi",
            base_dir: None,
        };
        let path = dir.path().join("out.pdf");
        let result = export(
            &source,
            &ExportStyle::default(),
            &path,
            Path::new(executable),
        );
        (result, dir)
    }

    fn files(dir: &tempfile::TempDir) -> usize {
        std::fs::read_dir(dir.path()).unwrap().count()
    }

    #[test]
    fn reports_a_worker_that_fails() {
        let (result, dir) = export_with("/usr/bin/false");
        let error = result.unwrap_err().to_string();
        assert!(error.contains("stopped unexpectedly"), "{error}");
        assert_eq!(files(&dir), 0);
    }

    #[test]
    fn rejects_a_worker_that_writes_no_pdf() {
        // EXTERNAL(posix): Drain stdin before exiting so the parent writer does not hit EPIPE first.
        let scripts = tempfile::tempdir().unwrap();
        let worker = scripts.path().join("worker");
        std::fs::write(&worker, "#!/bin/sh\ncat > /dev/null\n").unwrap();
        std::fs::set_permissions(&worker, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let (result, dir) = export_with(worker.to_str().unwrap());
        let error = result.unwrap_err().to_string();
        assert!(error.contains("incomplete file"), "{error}");
        assert_eq!(files(&dir), 0);
    }

    #[test]
    fn reports_a_worker_that_cannot_start() {
        let (result, dir) = export_with("/nonexistent/moonlit");
        assert!(result.unwrap_err().to_string().contains("couldn’t start"));
        assert_eq!(files(&dir), 0);
    }
}
