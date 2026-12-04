//! The one place Bridge's dashboard sign-in depends on Orka's own code: its `/login#token=` route.
//! The fixture records the pinned Orka source; moving the pin without re-recording it fails here.
use bridge_engine::clusters::dashboard::{SIGN_IN_FRAGMENT, SIGN_IN_PATH};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/orka-dashboard-sign-in.json")).unwrap()
}
fn excerpt(fixture: &Value, path: &str) -> String {
    let file = fixture["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == path)
        .unwrap_or_else(|| panic!("{path} is recorded"));
    assert_eq!(file["blob"].as_str().unwrap().len(), 40);
    file["excerpt"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_recorded_orka_is_the_pinned_orka() {
    let versions: Value =
        serde_json::from_str(include_str!("../../../images/guest/versions.json")).unwrap();
    assert_eq!(fixture()["orkaSource"], versions["orkaSource"]);
}

#[test]
fn orka_takes_the_token_from_the_fragment_before_its_router_runs() {
    let fixture = fixture();
    let capture = excerpt(&fixture, "ui/src/lib/login-return.ts");
    assert!(capture.contains(&format!("const hashTokenPrefix = '#{SIGN_IN_FRAGMENT}'")));
    // Removed from the address and history at once, then held only in memory.
    let replaced = capture
        .find("window.history.replaceState(window.history.state, '', pathname + search)")
        .unwrap();
    let taken = capture
        .find("const token = hash.slice(hashTokenPrefix.length)")
        .unwrap();
    assert!(replaced < taken);
    let app = excerpt(&fixture, "ui/src/app.tsx");
    assert!(app.find("captureHashToken()").unwrap() < app.find("createRouter({").unwrap());
}

#[test]
fn orka_validates_the_token_before_storing_it() {
    let login = excerpt(&fixture(), "ui/src/routes/login.tsx");
    let validate = login.find("fetch('/api/v1/auth/validate', {").unwrap();
    let bearer = login
        .find("headers: { 'Authorization': `Bearer ${t}` },")
        .unwrap();
    let stored = login.find("setToken(t)").unwrap();
    assert!(validate < bearer && bearer < stored);
}

#[test]
fn a_404_on_the_sign_in_page_means_the_dashboard_is_off() {
    let fixture = fixture();
    let probe = excerpt(&fixture, "cmd/cli/dashboard.go");
    assert!(probe.contains(&format!("server+\"{SIGN_IN_PATH}\"")));
    assert!(probe.contains("return resp.StatusCode == http.StatusNotFound"));
    let url = excerpt(&fixture, "cmd/cli/dashboard.go#url");
    assert!(url.contains(&format!("\"%s{SIGN_IN_PATH}#{SIGN_IN_FRAGMENT}%s\"")));
}
