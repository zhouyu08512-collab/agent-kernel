# Third-Party Licenses & Clean-Room Boundaries (`studio-next`)

## Project License

- **AK Studio (`studio-next` / `agent-kernel`)**: `MIT + NO CLAUDE License (MITNC-1.0)` (`LicenseRef-MITNC-1.0`) — Source-Available (Not OSI Open Source)

## Architectural References & Strict Legal Redlines

All Rust crates in `studio-next` are newly authored clean-room implementations.
Where architectural ideas were studied from open-source repositories during M0
audits, the following licensing boundaries are enforced by `scripts/ci_gates.py`
(`E2`):

| Reference Repository | Audited Commit | License | Policy in `studio-next` |
|---|---|---|---|
| `NVIDIA/NOCA` | `532a0fc9` | Apache-2.0 | Architectural study only; retain NOTICE if any Apache-2.0 code is ever adapted |
| `walidboulanouar/freefall` | `67d37571` | MIT | Architectural study only |
| `MiG-NJU/MiniSkydive` | `19013b59` | Apache-2.0 | Architectural study only; retain NOTICE if any Apache-2.0 code is ever adapted |
| `cloveric/tarobird` | `8f0de8a8` | AGPL-3.0 | **STRICT ZERO SOURCE COPYING** (clean-room ideas only; enforced by CI) |
| `pingdotgg/t3code` | `0aabe83f` | MIT | Architectural study only |
| `stablyai/orca` | `f3316f77` | MIT | Architectural study only |
| `hindsightai/hindsight` | `487aa5bd` | MIT | Architectural study only; **`jina-mlx` (CC BY-NC-4.0) STRICTLY FORBIDDEN** |
| `google-research/harness2` | `68688175` | Apache-2.0 | Architectural study only; retain NOTICE if any Apache-2.0 code is ever adapted |
| `garrytan/gstack` | `7a96b7f1` | MIT | Architectural study only; cross-browser Cookie/Keychain/DPAPI import strictly forbidden |

## Bundled Frontend Packages (`apps/studio-web`)

| Package | Version | License |
|---|---|---|
| `react`, `react-dom` | 19 | MIT |
| `@xterm/xterm`, `@xterm/addon-fit` | 6.0 / 0.11 | MIT |
| `marked` | 18.4 | MIT |
| `katex` | 0.19 | MIT |
| `mermaid` | 13.0 | MIT |
| `highlight.js` | 11.13 | BSD-3-Clause |

The `Lumicore` avatar geometry in `apps/studio-web/src/lumicore.ts` is ported from
`agent-kernel`, a project by the same author under the same `MITNC-1.0` license.

<!-- K385 仅核对本轮变更范围，未增加第三方依赖。许可正文不变。 -->
