pub fn preferred_locale() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .and_then(|s| s.split('"').nth(1).map(str::to_string))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}
