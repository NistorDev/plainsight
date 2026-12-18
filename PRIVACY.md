# Privacy Policy

Plainsight is designed to be **offline-first** with **no telemetry, no analytics, no crash reporting, and no advertising**.

## Data Collection

Plainsight and `pmon` do **not** collect, store remotely, or transmit any personal data, usage statistics, system identifiers, or process/network details to the author or any third party.

## Local Storage

All settings, alerts, and 30-day resource history are stored strictly on your own machine:

- Next to the executable in a portable `data` folder (when writable), or
- **Windows:** `%LOCALAPPDATA%\Plainsight`
- **Linux:** `$XDG_DATA_HOME/plainsight` (default `~/.local/share/plainsight`)

Deleting that folder removes all stored data.

## Network Activity

Plainsight only makes outbound HTTPS requests in the following transparent cases:

1. **Update checks (optional, can be turned off in About):** Queries the public GitHub Releases API (`api.github.com/repos/NistorDev/plainsight/releases/latest`) once per day to check if a newer release exists. When you click **Update now**, it downloads the release binary from `github.com/NistorDev/plainsight/releases/download/...` and verifies its byte size and SHA-256 digest.
2. **Windows CPU temperatures (opt-in only):** Only if you explicitly click **Hardware → Enable temperatures**, Plainsight downloads the signed open-source [PawnIO 2.2.0](https://github.com/namazso/PawnIO.Setup) installer from GitHub and verifies its hardcoded SHA-256 checksum before running it.
3. **External links (user click only):** Clicking **Report an issue** opens GitHub Issues in your browser pre-filled only with the Plainsight version, OS name, and CPU architecture (no hostname, username, or file paths). Clicking **Buy me a coffee** opens Ko-fi in your browser.

## Contact

For privacy or security questions, please see [SECURITY.md](SECURITY.md) or open an issue on [GitHub](https://github.com/NistorDev/plainsight/issues).
