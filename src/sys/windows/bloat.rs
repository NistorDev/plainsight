//! Preinstalled apps and ads in Windows. Everything only for the user's account, reversible.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Advice {
    /// Usually nobody uses them.
    Useless,
    /// Depends on the person; says when it makes sense.
    Depends,
    Keep,
}

#[derive(Clone, Debug)]
pub struct StoreApp {
    pub name: String,
    /// The full package name, for uninstalling.
    pub full: String,
    pub family: String,
    pub advice: Advice,
    pub about: &'static str,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Removed {
    pub name: String,
    pub family: String,
}

/// Components that other programs or Windows depend on: they do not even appear in the list.
const PARTS: &[&str] = &[
    "Microsoft.WindowsStore",
    "Microsoft.StorePurchaseApp",
    "Microsoft.DesktopAppInstaller",
    "Microsoft.Winget",
    "MicrosoftCorporationII.WinAppRuntime",
    "Microsoft.WindowsAppRuntime",
    "Microsoft.WinAppRuntime",
    "Microsoft.ApplicationCompatibilityEnhancements",
    "Microsoft.LanguageExperiencePack",
    "Microsoft.Ink.",
    "Microsoft.Services.Store",
    "Microsoft.SecHealthUI",
    "Microsoft.6365217CE6EB4",
    "Microsoft.Xbox.TCUI",
    "Microsoft.XboxIdentityProvider",
    "AppUp.",
    "RealtekSemiconductor",
    "NVIDIACorp",
    "AdvancedMicroDevices",
];

use Advice::{Depends, Useless};
const KNOWN: &[(&str, &str, Advice, &str)] = &[
    ("Microsoft.MicrosoftSolitaireCollection", "Solitaire Collection", Useless, "game with ads"),
    ("Microsoft.MicrosoftMahjong", "Mahjong", Useless, "game with ads"),
    ("Microsoft.MicrosoftJigsaw", "Jigsaw", Useless, "game with ads"),
    ("Microsoft.MicrosoftSudoku", "Sudoku", Useless, "game with ads"),
    ("Microsoft.MicrosoftMinesweeper", "Minesweeper", Useless, "game with ads"),
    ("king.com.", "Candy Crush", Useless, "game with ads"),
    ("Clipchamp.", "Clipchamp", Useless, "video editor, with a subscription"),
    ("Microsoft.BingNews", "News", Useless, "news and ads"),
    ("Microsoft.BingWeather", "Weather", Useless, "weather, with ads"),
    ("Microsoft.BingSearch", "Bing Search", Useless, "web results in Start search"),
    ("Microsoft.BingFinance", "Finance", Useless, "news and ads"),
    ("Microsoft.BingSports", "Sports", Useless, "news and ads"),
    ("Microsoft.StartExperiencesApp", "Content for widgets", Useless, "the news in widgets"),
    (
        "MicrosoftWindows.Client.WebExperience",
        "Widgets",
        Useless,
        "the widgets panel on the taskbar",
    ),
    ("Microsoft.WidgetsPlatformRuntime", "Widgets (component)", Useless, "the widgets panel"),
    ("Microsoft.WindowsFeedbackHub", "Feedback Hub", Useless, "feedback sent to Microsoft"),
    ("Microsoft.GetHelp", "Get Help", Useless, "online help"),
    ("Microsoft.Getstarted", "Tips", Useless, "Windows introductions"),
    ("Microsoft.People", "People", Useless, "old contacts app, retired"),
    ("Microsoft.ZuneVideo", "Movies & TV", Useless, "movie store, closed"),
    ("Microsoft.WindowsMaps", "Maps", Useless, "retired by Microsoft"),
    ("Microsoft.MixedReality.Portal", "Mixed Reality", Useless, "only for old VR headsets"),
    ("Microsoft.Microsoft3DViewer", "3D Viewer", Useless, "3D models"),
    ("Microsoft.Print3D", "Print 3D", Useless, "retired by Microsoft"),
    ("Microsoft.SkypeApp", "Skype", Useless, "closed by Microsoft"),
    ("Microsoft.549981C3F5F10", "Cortana", Useless, "shut down by Microsoft"),
    (
        "Microsoft.MicrosoftOfficeHub",
        "Microsoft 365 (Office)",
        Useless,
        "launcher and ads; Office stays",
    ),
    ("MicrosoftCorporationII.MicrosoftFamily", "Family", Useless, "parental controls"),
    ("DB6EA5DB.", "CyberLink (for Dell)", Useless, "trial version, preinstalled"),
    (
        "DellInc.DellDigitalDelivery",
        "Dell Digital Delivery",
        Useless,
        "delivers programs bought with the PC",
    ),
    ("Facebook.", "Facebook", Useless, "preinstalled"),
    ("BytedancePte", "TikTok", Useless, "preinstalled"),
    ("7EE7776C.LinkedIn", "LinkedIn", Useless, "preinstalled"),
    ("AmazonVideo", "Prime Video", Useless, "preinstalled"),
    ("Disney", "Disney+", Useless, "preinstalled"),
    (
        "microsoft.windowscommunicationsapps",
        "Old Mail and Calendar",
        Depends,
        "replaced by Outlook; keep them if you still use them",
    ),
    ("Microsoft.OutlookForWindows", "New Outlook", Depends, "keep it if you read your mail in it"),
    ("Microsoft.YourPhone", "Phone Link", Depends, "links the phone to the PC"),
    ("MicrosoftWindows.CrossDevice", "Cross Device", Depends, "links the phone to the PC"),
    ("Microsoft.GamingApp", "Xbox", Depends, "only if you play games"),
    ("Microsoft.XboxGamingOverlay", "Xbox Game Bar", Depends, "Win+G, screen recording"),
    ("Microsoft.XboxGameOverlay", "Xbox Game Overlay", Depends, "only if you play games"),
    ("Microsoft.XboxSpeechToTextOverlay", "Xbox Speech to Text", Depends, "only if you play games"),
    ("Microsoft.XboxApp", "Xbox (old)", Depends, "only if you play games"),
    ("Microsoft.Todos", "To Do", Depends, "task lists"),
    ("Microsoft.PowerAutomateDesktop", "Power Automate", Depends, "automations"),
    (
        "Microsoft.MicrosoftStickyNotes",
        "Sticky Notes",
        Depends,
        "the notes stay only in your Microsoft account",
    ),
    ("Microsoft.Copilot", "Copilot", Depends, "AI assistant"),
    ("Microsoft.Windows.Ai.Copilot", "Copilot (component)", Depends, "AI assistant"),
    ("MicrosoftTeams", "Teams (personal)", Depends, "the one for work is another program"),
    ("DellInc.DellSupportAssist", "Dell SupportAssist", Depends, "Dell diagnostics and drivers"),
    ("DellInc.DellOptimizer", "Dell Optimizer", Depends, "Dell settings"),
    (
        "DellInc.DellCommandUpdate",
        "Dell Command Update",
        Depends,
        "updates the drivers and the BIOS",
    ),
    ("PortraitDisplays.", "Dell PremierColor", Depends, "monitor colors"),
    ("MSWP.DellTypeC", "Dell Type-C Status", Depends, "state of the USB-C ports"),
    ("SpotifyAB.", "Spotify", Depends, "sometimes comes preinstalled"),
    ("Microsoft.ZuneMusic", "Media Player", Depends, "audio/video player"),
];

/// `None` = component, not shown.
fn judge(package: &str) -> Option<(Option<&'static str>, Advice, &'static str)> {
    let low = package.to_lowercase();
    let starts = |p: &str| low.starts_with(&p.to_lowercase());
    if PARTS.iter().any(|p| starts(p)) || low.contains("extension") {
        return None;
    }
    let hit = KNOWN.iter().find(|k| starts(k.0));
    Some(hit.map_or((None, Advice::Keep, ""), |k| (Some(k.1), k.2, k.3)))
}

/// The Store apps installed by this account.
pub fn store_apps() -> Result<Vec<StoreApp>, String> {
    let t = powershell(
        "$n=@{}; Get-StartApps | ForEach-Object { $n[($_.AppID -split '!')[0]]=$_.Name }; \
            Get-AppxPackage | Where-Object { -not $_.IsFramework -and -not \
            $_.NonRemovable -and $_.SignatureKind -eq 'Store' } | ForEach-Object { \
            \"$($_.Name)|$($_.PackageFullName)|$($_.PackageFamilyName)|$($n[$_.PackageFamilyName])\" \
            }",
    )?;
    let mut out: Vec<StoreApp> = t
        .lines()
        .filter_map(|l| {
            let mut f = l.trim().splitn(4, '|');
            let (pack, full, family, shown) = (f.next()?, f.next()?, f.next()?, f.next()?);
            let (known, advice, about) = judge(pack)?;
            // "CyberLink (for Dell)" covers several programs: the name in Start is better.
            let name = if shown.is_empty() { known.unwrap_or(pack) } else { shown };
            Some(StoreApp {
                name: name.into(),
                full: full.into(),
                family: family.into(),
                advice,
                about,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.advice.cmp(&b.advice).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

pub fn remove_app(full: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-~".contains(c);
    if full.is_empty() || !full.chars().all(plain) {
        return Err("unexpected package name".into());
    }
    powershell(&format!("Remove-AppxPackage -Package '{full}'")).map(drop)
}

/// The app's page in the Microsoft Store, for reinstalling.
pub fn open_store(family: &str) {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-~".contains(c);
    if family.is_empty() || !family.chars().all(plain) {
        return;
    }
    open_url(&format!("ms-windows-store://pdp/?PFN={family}"));
}

/// A switch in the account's registry: 0 means off.
pub struct Switch {
    pub name: &'static str,
    pub about: &'static str,
    keys: &'static [(&'static str, &'static str)],
}

const CDM: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";
const ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

pub const SWITCHES: &[Switch] = &[
    Switch {
        name: "Silently installed apps",
        about: "Windows installs promoted games and apps by itself.",
        keys: &[
            (CDM, "SilentInstalledAppsEnabled"),
            (CDM, "ContentDeliveryAllowed"),
            (CDM, "OemPreInstalledAppsEnabled"),
            (CDM, "PreInstalledAppsEnabled"),
        ],
    },
    Switch {
        name: "Suggestions in the Start menu",
        about: "Recommended apps among your own.",
        keys: &[
            (CDM, "SystemPaneSuggestionsEnabled"),
            (CDM, "SubscribedContent-338388Enabled"),
            (ADV, "Start_IrisRecommendations"),
        ],
    },
    Switch {
        name: "Tips and suggestions through notifications",
        about: "\"Get more out of Windows\" and the like.",
        keys: &[
            (CDM, "SoftLandingEnabled"),
            (CDM, "SubscribedContent-338389Enabled"),
            (CDM, "SubscribedContent-310093Enabled"),
        ],
    },
    Switch {
        name: "Suggested content in Settings",
        about: "Ads for Microsoft services in the Settings app.",
        keys: &[
            (CDM, "SubscribedContent-338393Enabled"),
            (CDM, "SubscribedContent-353694Enabled"),
            (CDM, "SubscribedContent-353696Enabled"),
        ],
    },
    Switch {
        name: "Ads on the lock screen",
        about: "Jokes, tips and links over the picture.",
        keys: &[
            (CDM, "RotatingLockScreenOverlayEnabled"),
            (CDM, "SubscribedContent-338387Enabled"),
        ],
    },
    Switch {
        name: "Ads in Explorer",
        about: "OneDrive notices in file windows.",
        keys: &[(ADV, "ShowSyncProviderNotifications")],
    },
    Switch {
        name: "The \"Let's finish setting up\" screen",
        about: "Appears after some updates and offers you services.",
        keys: &[(
            r"Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement",
            "ScoobeSystemSettingEnabled",
        )],
    },
    Switch {
        name: "Advertising ID",
        about: "Apps can link your activity to an advertising profile.",
        keys: &[(r"Software\Microsoft\Windows\CurrentVersion\AdvertisingInfo", "Enabled")],
    },
    Switch {
        name: "Offers based on diagnostic data",
        about: "Personalized suggestions from telemetry.",
        keys: &[(
            r"Software\Microsoft\Windows\CurrentVersion\Privacy",
            "TailoredExperiencesWithDiagnosticDataEnabled",
        )],
    },
    Switch {
        name: "Web results in Start search",
        about: "Sends what you type to Bing. On some Windows versions the switch has no effect.",
        keys: &[(r"Software\Microsoft\Windows\CurrentVersion\Search", "BingSearchEnabled")],
    },
];

impl Switch {
    /// On as long as not all values are 0; a missing one means the factory value.
    pub fn on(&self) -> bool {
        !self.keys.iter().all(|(path, name)| {
            reg_values(HKEY_CURRENT_USER, path)
                .iter()
                .any(|v| v.0.eq_ignore_ascii_case(name) && v.1 == REG_DWORD && v.2 == [0; 4])
        })
    }

    pub fn set(&self, on: bool) -> Result<(), String> {
        let data = (on as u32).to_le_bytes();
        self.keys.iter().try_for_each(|(path, name)| {
            super::act::write(HKEY_CURRENT_USER, path, name, REG_DWORD, &data)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_not_offered() {
        for p in ["Microsoft.WindowsStore", "Microsoft.HEIFImageExtension", "AppUp.IntelX"] {
            assert!(judge(p).is_none(), "{p}");
        }
        assert_eq!(judge("Microsoft.MicrosoftSudoku").unwrap().1, Useless);
        assert_eq!(judge("Microsoft.WindowsCalculator").unwrap().1, Advice::Keep);
        assert!(remove_app("x'; Remove-Item C:\\").is_err());
    }
}
