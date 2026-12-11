# The agents' models: notices

Port OS installs three VRM models beside the tray (`agents/<id>/model.vrm`)
for the agents you can choose in the tray's Choose agent... window. They are
pixiv's VRoid sample models, which pixiv released under CC0 1.0 (public domain
dedication). They are installed unchanged.

| Agent | File | VRM title | Source | Licence | SHA-256 |
|---|---|---|---|---|---|
| Vita | `agents/vita/model.vrm` | ヴィータ | <https://hub.vroid.com/characters/6193066630030526355/models/3525604181073039892> | CC0 1.0, per <https://vroid.pixiv.help/hc/en-us/articles/360014900113> | `d8eff1ed09b41afb94e30da27997560fb901dde925c813f835ab1986708521bb` |
| Shibu | `agents/shibu/model.vrm` | 千駄ヶ谷渋 | <https://hub.vroid.com/characters/675572020956181239/models/4479743608263344465> | CC0 1.0, per <https://vroid.pixiv.help/hc/en-us/articles/360012381793> | `9adf1b44e959d2688d62c2dd558e74315d6aa40e3bf8d281390b7a85dc0df9b7` |
| Shino | `agents/shino/model.vrm` | 千駄ヶ谷篠 | <https://hub.vroid.com/characters/5860098757548846785/models/6567311261748429976> | CC0 1.0, per <https://vroid.pixiv.help/hc/en-us/articles/360013482714> | `f11b2648e7e588ae171ad1c32e465f84e5b130b1d1789e3a3702946c0981d2a9` |

Each file's own VRM 0.0 metadata says the same: VRoid Hub licence v1, usable
by everyone; redistribution, modification, and personal and corporate
commercial use allowed; credit unnecessary. We credit pixiv and VRoid anyway.

VRoid and VRoid Hub are pixiv Inc.'s. Port OS is not affiliated with or
endorsed by pixiv. The agents' names in Port OS (Vita, Shibu, Shino), their
voices and their sample lines are Port OS's, not pixiv's.

The CC0 1.0 legal code: <https://creativecommons.org/publicdomain/zero/1.0/legalcode>.

The voice samples (`agents/<id>/line-<n>.webm` in the source, built into the
tray) were recorded from OpenAI's GPT-Live voices through Codex with
`scripts/voice_samples.mjs`.
