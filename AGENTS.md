# Working on btrfs Volumes

- Read [the architecture](docs/ARCHITECTURE.md) and [the helper policy](SECURITY.md) before changing behavior.
- Keep source strings, comments and documentation in English. Follow TRANSLATIONS.md for localized resources. Preserve the application name and the `btrfs-gtk` gettext domain.
- Target released backend features. Detect optional capabilities and test the unavailable case.
- Keep GTK work on the main thread. Avoid blocking it on external commands.
- Edit sources, not generated files in build or target. Keep the application independently buildable.
- Run the checks in CONTRIBUTING.md. Use disposable storage for integration tests. Report any checks you could not run.
- A maintainer reviews changes and authorizes publication. A version tag can publish packages.
