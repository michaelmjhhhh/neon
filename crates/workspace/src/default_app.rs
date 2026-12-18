//! Which app Finder opens Markdown files in, and asking macOS to make it
//! Moonlit. macOS shows its own confirmation first, so the user decides.

use gpui_kit::SharedString;

/// The app that opens Markdown files from Finder.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Handler {
    Moonlit,
    /// Another app, by its display name, or none at all.
    Other(Option<SharedString>),
}

/// The current handler, or `None` when this build can't be one: a build
/// outside an app bundle, such as `cargo run`, or another system.
pub(crate) fn current() -> Option<Handler> {
    #[cfg(target_os = "macos")]
    return mac::current();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Ask macOS to open Markdown files with this app. Resolves once the user
/// answers macOS's confirmation; read `current` then for the outcome, since
/// declining and failing both leave the handler as it was.
pub(crate) fn make_default() -> impl Future<Output = ()> {
    #[cfg(target_os = "macos")]
    let answered = mac::make_default();
    #[cfg(not(target_os = "macos"))]
    let answered = None::<futures::channel::oneshot::Receiver<()>>;
    async move {
        if let Some(answered) = answered {
            answered.await.ok();
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Mutex;

    use block2::RcBlock;
    use futures::channel::oneshot;
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol as _;
    use objc2::sel;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSError, NSFileManager, NSString, NSURL};
    use objc2_uniform_type_identifiers::UTType;

    use super::Handler;

    pub(super) fn current() -> Option<Handler> {
        let moonlit = NSBundle::mainBundle();
        app_url(&moonlit)?;
        let markdown = markdown()?;
        let handler = NSWorkspace::sharedWorkspace().URLForApplicationToOpenContentType(&markdown);
        let Some(handler) = handler else {
            return Some(Handler::Other(None));
        };
        // By bundle identifier, so any copy of Moonlit counts, not only this one.
        let id = NSBundle::bundleWithURL(&handler).and_then(|bundle| bundle.bundleIdentifier());
        if id.is_some() && id == moonlit.bundleIdentifier() {
            return Some(Handler::Moonlit);
        }
        let name = handler.path().map(|path| {
            NSFileManager::defaultManager()
                .displayNameAtPath(&path)
                .to_string()
        });
        Some(Handler::Other(name.map(Into::into)))
    }

    /// `None` when there is nothing to ask: see `current`.
    pub(super) fn make_default() -> Option<oneshot::Receiver<()>> {
        let app = app_url(&NSBundle::mainBundle())?;
        let markdown = markdown()?;
        let (answered, receiver) = oneshot::channel();
        // macOS calls this once, on a queue of its own.
        let answered = Mutex::new(Some(answered));
        let completion = RcBlock::new(move |_: *mut NSError| {
            if let Some(answered) = answered.lock().ok().and_then(|mut it| it.take()) {
                answered.send(()).ok();
            }
        });
        NSWorkspace::sharedWorkspace()
            .setDefaultApplicationAtURL_toOpenContentType_completionHandler(
                &app,
                &markdown,
                Some(&completion),
            );
        Some(receiver)
    }

    /// The app bundle's URL, if this build runs from one on macOS 12 or
    /// later, which has the workspace calls above; Moonlit also runs on 11.
    fn app_url(bundle: &NSBundle) -> Option<Retained<NSURL>> {
        let supported = NSWorkspace::sharedWorkspace().respondsToSelector(
            sel!(setDefaultApplicationAtURL:toOpenContentType:completionHandler:),
        );
        (supported && bundle.bundlePath().to_string().ends_with(".app")).then(|| bundle.bundleURL())
    }

    fn markdown() -> Option<Retained<UTType>> {
        UTType::typeWithIdentifier(&NSString::from_str("net.daringfireball.markdown"))
    }
}
