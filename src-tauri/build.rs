fn main() {
    // The external-link App Link scope is immutable for a build. Changing this
    // value must rebuild the policy instead of silently keeping the old origin.
    println!("cargo:rerun-if-env-changed=GOSSLAN_APP_LINK_BASE_URL");
    tauri_build::build()
}
