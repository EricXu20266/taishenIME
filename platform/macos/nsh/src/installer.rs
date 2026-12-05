use std::{ffi::CStr, path::Path, process::Command, ptr::NonNull};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CFURL,
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSString};

const INSTALLED: &str = "/Library/Input Methods/TaishenIME.app";
const EXECUTABLE: &str = "Contents/MacOS/TaishenIME";

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceID: &'static CFString;
    static kTISPropertyLocalizedName: &'static CFString;
    static kTISPropertyInputSourceIsEnabled: &'static CFString;
    static kTISPropertyInputSourceIsSelectCapable: &'static CFString;
    static kTISPropertyInputSourceIsSelected: &'static CFString;
    fn TISCreateInputSourceList(
        filter: &CFDictionary<CFString, CFString>,
        include_disabled: u8,
    ) -> *mut CFArray<CFType>;
    fn TISGetInputSourceProperty(input: &CFType, property: &CFString) -> *const CFType;
    fn TISRegisterInputSource(location: &CFURL) -> i32;
    fn TISEnableInputSource(input: &CFType) -> i32;
    fn TISDisableInputSource(input: &CFType) -> i32;
}

fn primary_mode() -> Option<String> {
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(INSTALLED))?;
    let modes = bundle
        .objectForInfoDictionaryKey(&NSString::from_str("ComponentInputModeDict"))?
        .downcast::<NSDictionary>()
        .ok()?;
    let visible = modes
        .objectForKey(&NSString::from_str("tsVisibleInputModeOrderedArrayKey"))?
        .downcast::<NSArray>()
        .ok()?;
    Some(
        visible
            .firstObject()?
            .downcast::<NSString>()
            .ok()?
            .to_string(),
    )
}

fn property(input: &CFType, key: &CFString) -> Option<CFRetained<CFType>> {
    let value = unsafe { TISGetInputSourceProperty(input, key) };
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::retain(value) })
}

fn source_with_id(id: &str) -> Option<CFRetained<CFType>> {
    let id = CFString::from_str(id);
    let filter = CFDictionary::from_slices(&[unsafe { kTISPropertyInputSourceID }], &[&*id]);
    let sources = NonNull::new(unsafe { TISCreateInputSourceList(&filter, 1) })?;
    let sources = unsafe { CFRetained::from_raw(sources) };
    sources.get(0)
}

fn flag(input: &CFType, key: &CFString) -> bool {
    property(input, key)
        .and_then(|value| value.downcast::<CFBoolean>().ok())
        .is_some_and(|flag| flag.value())
}

fn run(program: impl AsRef<Path>, args: &[&str]) -> Result<(), String> {
    let program = program.as_ref();
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with {status}.", program.display()))
    }
}

fn run_as_administrator(script: &str) -> Result<(), String> {
    run(
        "/usr/bin/osascript",
        &[
            "-e",
            r"
on run arguments
    do shell script (item 1 of arguments) with administrator privileges
end run
",
            script,
        ],
    )
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn install_bundle(source: &str) -> Result<(), String> {
    if Path::new(source)
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("app")
    {
        return Err("Install from the packaged .app bundle.".into());
    }
    run_as_administrator(&format!(
        r#"set -eu
source={}
target={}
stage=$(/usr/bin/mktemp -d "${{target%/*}}/.taishen-install.XXXXXXXX")
trap '/bin/rm -rf "$stage"' EXIT
/usr/bin/ditto "$source" "$stage/new"
/usr/bin/codesign --verify --strict "$stage/new"
/usr/sbin/chown -R root:wheel "$stage/new"
if [ -e "$target" ]; then
    /bin/mv "$target" "$stage/old"
fi
if ! /bin/mv "$stage/new" "$target"; then
    if [ -e "$stage/old" ] && ! /bin/mv "$stage/old" "$target"; then
        trap - EXIT
        echo "Previous bundle retained at $stage/old" >&2
    fi
    exit 1
fi"#,
        quote(source),
        quote(INSTALLED),
    ))
}

fn install() -> Result<(), String> {
    if unsafe { libc::geteuid() } == 0 {
        return Err("Run --install from the signed-in macOS desktop session without sudo.".into());
    }
    let source = NSBundle::mainBundle().bundlePath().to_string();
    if source != INSTALLED {
        install_bundle(&source)?;
        let executable = Path::new(INSTALLED).join(EXECUTABLE);
        run(&executable, &["--install"])?;
        return run(&executable, &["--status"]);
    }
    let location = CFURL::from_directory_path(INSTALLED).ok_or("Invalid installation path.")?;
    let result = unsafe { TISRegisterInputSource(&location) };
    if result != 0 {
        return Err(format!(
            "TISRegisterInputSource returned OSStatus {result}."
        ));
    }
    let (id, source) = installed_source()?;
    if !flag(&source, unsafe { kTISPropertyInputSourceIsEnabled }) {
        let result = unsafe { TISEnableInputSource(&source) };
        if result != 0 {
            return Err(format!(
                "TISEnableInputSource returned OSStatus {result} for {id}."
            ));
        }
    }
    let select_capable = source_with_id(&id).is_some_and(|enabled| {
        flag(&enabled, unsafe { kTISPropertyInputSourceIsEnabled })
            && flag(&enabled, unsafe { kTISPropertyInputSourceIsSelectCapable })
    });
    if !select_capable {
        return Err(format!(
            "macOS listed {id}, but the input mode is not enabled and selectable."
        ));
    }
    println!("Enabled {id}.");
    Ok(())
}

fn installed_source() -> Result<(String, CFRetained<CFType>), String> {
    let id = primary_mode().ok_or("The installed bundle has no visible input mode.")?;
    let source = source_with_id(&id).ok_or_else(|| format!("macOS did not enumerate {id}."))?;
    Ok((id, source))
}

fn status() -> Result<(), String> {
    if !Path::new(INSTALLED).is_dir() {
        return Err(format!("Input method bundle missing at {INSTALLED}."));
    }
    println!("Installed bundle: {INSTALLED}");
    let (id, source) = installed_source()?;
    println!("Input source: {id}");
    if let Some(name) = property(&source, unsafe { kTISPropertyLocalizedName })
        .and_then(|value| value.downcast::<CFString>().ok())
    {
        println!("Display name: {name}");
    }
    println!(
        "Enabled: {}",
        flag(&source, unsafe { kTISPropertyInputSourceIsEnabled })
    );
    println!(
        "Selectable: {}",
        flag(&source, unsafe { kTISPropertyInputSourceIsSelectCapable })
    );
    println!(
        "Selected: {}",
        flag(&source, unsafe { kTISPropertyInputSourceIsSelected })
    );
    Ok(())
}

fn uninstall() -> Result<(), String> {
    if let Ok((id, source)) = installed_source()
        && flag(&source, unsafe { kTISPropertyInputSourceIsEnabled })
    {
        let result = unsafe { TISDisableInputSource(&source) };
        if result != 0 {
            return Err(format!(
                "TISDisableInputSource returned OSStatus {result} for {id}."
            ));
        }
    }
    run_as_administrator(&format!("/bin/rm -rf {}", quote(INSTALLED)))?;
    println!("Removed {INSTALLED}");
    Ok(())
}

pub fn installer_command(argument: &CStr) -> i32 {
    let result = match argument.to_bytes() {
        b"--install" => install(),
        b"--uninstall" => uninstall(),
        b"--status" => status(),
        _ => return -1,
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("Error: {error}");
            1
        }
    }
}
