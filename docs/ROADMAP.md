# Roadmap

Ideas planned for later versions. Nothing here is promised for a date; each still has to keep PeregrineView fast and small (see [CONTRIBUTING.md](../CONTRIBUTING.md)).

## Later

- **Thumbnails in Windows Explorer.** A thumbnail handler, so `.svg` and `.svgz` files show a preview of the picture in Explorer instead of a plain icon. It is a separate DLL that Explorer loads (`IThumbnailProvider`), registered by the installer, drawing with the same resvg code. It is a big piece of work, planned for a much later release.
