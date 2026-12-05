use nsh_platform_macos::objc2::rc::Retained;
use objc2_foundation::{NSBundle, NSString, NSUserDefaults};

pub(crate) const KEY: &str = "InterfaceLanguage";
pub(crate) const COUNT: i32 = 4;

#[unsafe(no_mangle)]
pub(crate) extern "C" fn taishen_locale_saved() -> i32 {
    let value = NSUserDefaults::standardUserDefaults().integerForKey(&NSString::from_str(KEY));
    i32::try_from(value)
        .ok()
        .filter(|value| (0..COUNT).contains(value))
        .unwrap_or(0)
}

pub(crate) fn bundle(language: i32) -> Retained<NSBundle> {
    let main = NSBundle::mainBundle();
    if language == 0 {
        return main;
    }
    let name = ["zh-Hans", "zh-Hant", "en"][(language - 1) as usize];
    main.pathForResource_ofType(
        Some(&NSString::from_str(name)),
        Some(&NSString::from_str("lproj")),
    )
    .and_then(|path| NSBundle::bundleWithPath(&path))
    .unwrap_or(main)
}

pub(crate) fn text(bundle: &NSBundle, key: &str) -> String {
    bundle
        .localizedStringForKey_value_table(&NSString::from_str(key), None, None)
        .to_string()
}
