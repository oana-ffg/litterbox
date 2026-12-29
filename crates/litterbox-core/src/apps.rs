//! Names of installed apps, for folders that are named after bundle identifiers.
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct Apps {
    /// Lowercase bundle identifier to app name.
    names: BTreeMap<String, String>,
}

impl Apps {
    #[cfg(target_os = "macos")]
    pub fn installed(places: &crate::places::Places) -> Self {
        #[derive(serde::Deserialize)]
        struct Info {
            #[serde(rename = "CFBundleIdentifier")]
            id: String,
        }
        let folders = [
            "/Applications".into(),
            "/Applications/Utilities".into(),
            "/System/Applications".into(),
            "/System/Applications/Utilities".into(),
            places.home.join("Applications"),
        ];
        let names = folders
            .iter()
            // A missing folder or an odd bundle only costs a friendly name.
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = path
                    .file_stem()
                    .filter(|_| path.extension().is_some_and(|e| e == "app"))?;
                let info: Info = plist::from_file(path.join("Contents/Info.plist")).ok()?;
                Some((info.id.to_lowercase(), name.to_string_lossy().into_owned()))
            })
            .collect();
        Self { names }
    }
    #[cfg(not(target_os = "macos"))]
    pub fn installed(_: &crate::places::Places) -> Self {
        Self::default()
    }

    /// The app behind a folder name such as `com.spotify.client` or `group.com.apple.notes`.
    pub fn name(&self, folder: &str) -> Option<&str> {
        let lower = folder.to_lowercase();
        // Group containers put `group.` or a ten-character team ID in front.
        let bare = lower.strip_prefix("group.").unwrap_or(&lower);
        let bare = match bare.split_once('.') {
            Some((team, rest)) if team.len() == 10 && !rest.is_empty() => rest,
            _ => bare,
        };
        let mut id = bare;
        loop {
            if let Some(name) = self.names.get(id) {
                return Some(name);
            }
            // Helpers extend their app's identifier, but two parts only name the developer.
            id = id
                .rsplit_once('.')
                .map(|(start, _)| start)
                .filter(|start| start.matches('.').count() >= 2)?;
        }
    }

    /// Whether a folder is named after a third-party app that is not installed.
    pub fn is_leftover(&self, folder: &str) -> bool {
        !self.names.is_empty()
            && folder.matches('.').count() >= 2
            && ["com.", "org.", "io.", "net.", "dev.", "app."]
                .iter()
                .any(|start| folder.starts_with(start))
            && !folder.starts_with("com.apple.")
            && self.name(folder).is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_app_behind_an_identifier() {
        let apps = Apps {
            names: [
                ("com.spotify.client", "Spotify"),
                ("com.acme.studio", "Studio"),
            ]
            .map(|(id, name)| (id.into(), name.into()))
            .into(),
        };
        assert_eq!(apps.name("com.spotify.client"), Some("Spotify"));
        assert_eq!(apps.name("group.com.acme.studio"), Some("Studio"));
        assert_eq!(
            apps.name("RY297J6VR2.com.acme.Studio.helper"),
            Some("Studio")
        );
        assert_eq!(apps.name("com.acme.other"), None);
        assert!(apps.is_leftover("com.gone.app"));
        assert!(!apps.is_leftover("com.spotify.client") && !apps.is_leftover("com.apple.mail"));
        assert!(!apps.is_leftover("Google"));
    }
}
