use gpui_kit::SharedString;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Handler {
    Moonlit,
    Other(Option<SharedString>),
}

pub(crate) fn current() -> Option<Handler> {
    #[cfg(target_os = "macos")]
    return mac::current();
    #[cfg(not(target_os = "macos"))]
    None
}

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

    pub(super) fn make_default() -> Option<oneshot::Receiver<()>> {
        let app = app_url(&NSBundle::mainBundle())?;
        let markdown = markdown()?;
        let (answered, receiver) = oneshot::channel();
        // EXTERNAL(appkit): NSWorkspace invokes the completion handler once on an arbitrary dispatch queue.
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

    // EXTERNAL(appkit): setDefaultApplicationAtURL:toOpenContentType:completionHandler: requires macOS 12+, while Moonlit targets macOS 11.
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
