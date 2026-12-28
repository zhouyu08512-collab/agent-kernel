use std::path::PathBuf;
use studio_seams::{AriaElementRef, IsolatedBrowserProfile};

#[test]
fn contract_workbench_seam_positive_validates_aria_ref_and_isolated_profile() {
    let el = AriaElementRef {
        ref_id: "@e42".to_string(),
        role: "button".to_string(),
        accessible_name: "Submit".to_string(),
        tab_id: "tab-1".to_string(),
    };
    assert_eq!(el.validate(), Ok(()));

    let prof = IsolatedBrowserProfile {
        profile_id: "iso-1".to_string(),
        profile_dir: PathBuf::from("/tmp/studio-next-browser-profile-1"),
        headless: true,
        owns_only_tab_id: Some("tab-1".to_string()),
    };
    assert_eq!(prof.validate_isolated(), Ok(()));
}

#[test]
fn contract_workbench_seam_negative_rejects_bad_aria_ref_and_personal_chrome_profile() {
    let bad_el = AriaElementRef {
        ref_id: "#submit-btn".to_string(),
        role: "button".to_string(),
        accessible_name: "Submit".to_string(),
        tab_id: "tab-1".to_string(),
    };
    assert_eq!(bad_el.validate(), Err("invalid_aria_ref_prefix"));

    let chrome_prof = IsolatedBrowserProfile {
        profile_id: "steal".to_string(),
        profile_dir: PathBuf::from(
            "/Users/example/Library/Application Support/Google/Chrome/Default",
        ),
        headless: true,
        owns_only_tab_id: None,
    };
    assert_eq!(
        chrome_prof.validate_isolated(),
        Err("personal_browser_profile_forbidden")
    );
}
