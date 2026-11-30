# Abajoue

> Les abajoues, ce sont les poches dans les joues du hamster : il y stocke tout pour plus tard.

Gestionnaire d'historique du presse-papier pour macOS, inspiré de [Maccy](https://github.com/p0deje/Maccy).
Les textes et les captures d'écran sont rangés séparément.

## Stack

- [Tauri 2](https://tauri.app) : coquille native de l'app
- React + TypeScript (Vite) : l'interface
- Rust : la capture du presse-papier, le stockage et l'accès au système

## Développement

Prérequis : Rust (via rustup), Node et pnpm.

```bash
pnpm install
pnpm tauri dev
```
