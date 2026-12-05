use std::process::ExitCode;

use nsh_platform_macos::{
    objc2::{
        ClassType, MainThreadMarker, MainThreadOnly, define_class,
        rc::{Allocated, Retained, autoreleasepool},
        runtime::{AnyClass, AnyObject, ProtocolObject},
    },
    objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate},
    objc2_foundation::{NSBundle, NSNotification, NSObject, NSObjectProtocol, NSString},
};

#[link(name = "InputMethodKit", kind = "framework")]
unsafe extern "C" {}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TaishenHostApplicationDelegate"]
    struct ApplicationDelegate;

    unsafe impl NSObjectProtocol for ApplicationDelegate {}

    unsafe impl NSApplicationDelegate for ApplicationDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn ready(&self, _notification: &NSNotification) {
            taishen_macos_ui::start_host();
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn shutdown(&self, _notification: &NSNotification) {
            taishen_macos_ui::stop_host();
        }
    }
);

fn run() -> Result<(), &'static str> {
    let main = MainThreadMarker::new().ok_or("The input method must run on the main thread.")?;
    let bundle = NSBundle::mainBundle();
    let connection = bundle
        .objectForInfoDictionaryKey(&NSString::from_str("InputMethodConnectionName"))
        .and_then(|value| value.downcast::<NSString>().ok())
        .ok_or("Missing InputMethodConnectionName in Info.plist.")?;
    let identifier = bundle
        .bundleIdentifier()
        .ok_or("Missing bundle identifier.")?;
    let class = AnyClass::get(c"IMKServer").ok_or("InputMethodKit did not register IMKServer.")?;
    let server: Option<Retained<AnyObject>> = unsafe {
        let allocated: Allocated<AnyObject> = nsh_platform_macos::objc2::msg_send![class, alloc];
        nsh_platform_macos::objc2::msg_send![allocated, initWithName: &*connection, bundleIdentifier: &*identifier]
    };
    let _server = server.ok_or("Could not start the InputMethodKit server.")?;
    let delegate: Retained<ApplicationDelegate> =
        unsafe { nsh_platform_macos::objc2::msg_send![ApplicationDelegate::class(), new] };
    let app = NSApplication::sharedApplication(main);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.run();
    Ok(())
}

fn main() -> ExitCode {
    if let Some(argument) = std::env::args().nth(1) {
        if let Ok(argument) = std::ffi::CString::new(argument) {
            let status = taishen_macos_ui::installer_command(&argument);
            if status >= 0 {
                return ExitCode::from(status as u8);
            }
        }
    }
    match autoreleasepool(|_| run()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("[TaishenIME] {error}");
            ExitCode::FAILURE
        }
    }
}
