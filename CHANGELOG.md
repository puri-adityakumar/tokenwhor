# Changelog

## 0.1.0 (2026-12-05)


### Features

* **beta:** merge the hybrid interfaces [skip ci] ([e5af75a](https://github.com/puri-adityakumar/tokenwhor/commit/e5af75af377136dfa2aeabccd1516449d0a11fdf))
* **desktop:** default reopen cooldown to 3h and add setting ([350cf12](https://github.com/puri-adityakumar/tokenwhor/commit/350cf12a93b37fb15d2d711a5cf9eb8ca0277c41))
* **desktop:** port the native dashboard and tray to Windows and Linux ([4bd197e](https://github.com/puri-adityakumar/tokenwhor/commit/4bd197ece321b3ea9aa7249da613722a0876fa5e))
* **interfaces:** add hybrid terminal and native dashboards ([ee3bda2](https://github.com/puri-adityakumar/tokenwhor/commit/ee3bda27c9a445f3f09c41767298687f5a04cbca))
* **server:** add pairing codes, auto-reconnect, and Render deploy config ([4a1a018](https://github.com/puri-adityakumar/tokenwhor/commit/4a1a0189a4e0a676b45de51b026eed499e3f9302))
* share onboarding, device settings and synced usage across interfaces ([d6b893c](https://github.com/puri-adityakumar/tokenwhor/commit/d6b893c80f54fa9a881157c518dd872baeaaf376))


### Bug Fixes

* **app:** keep interactive refresh responsive during credential changes ([b721ef2](https://github.com/puri-adityakumar/tokenwhor/commit/b721ef2be0d5be85cdccfd461f8e08e48ade6f9e))
* **app:** use the current enrollment throughout setup and refresh ([559f49a](https://github.com/puri-adityakumar/tokenwhor/commit/559f49a68a41bd89d4f0852f0b3011f107205ff9))
* **beta:** fit widget totals and align the sync smoke check [skip ci] ([cc438f3](https://github.com/puri-adityakumar/tokenwhor/commit/cc438f3726b33669e1be07818081043818a4b174))
* **ci:** use macos-15 runner for Apple Silicon release builds ([0399b6d](https://github.com/puri-adityakumar/tokenwhor/commit/0399b6dd8fcabd2a6f47e65327f4b5be830b7211))
* **cli:** discover collector data on Windows and Linux ([828b29f](https://github.com/puri-adityakumar/tokenwhor/commit/828b29f2a31af93e163b049e80e3f47b77f8f8f3))
* **cli:** limit owner-token permission metadata to Unix ([ffd1b80](https://github.com/puri-adityakumar/tokenwhor/commit/ffd1b80637d40594d99c2a5e7e7116370394c5cd))
* **desktop:** align chart click targets with plot ([62b0e2e](https://github.com/puri-adityakumar/tokenwhor/commit/62b0e2e92496380dab878dbd3f48bea7c16182be))
* **desktop:** find newly opened X11 windows before WM registration ([f575bf7](https://github.com/puri-adityakumar/tokenwhor/commit/f575bf7f74978cd7ac5e1fc9431a22a4a03adc2c))
* **desktop:** give X11 widget its initial tray-relative bounds ([cefd632](https://github.com/puri-adityakumar/tokenwhor/commit/cefd63263022bafbaf0e93c8f1ccfa23867852ec))
* **desktop:** retain libc compatibility with GPUI on Linux ([ad83c33](https://github.com/puri-adityakumar/tokenwhor/commit/ad83c334be0d82138c4fceb9933bbe46126c648e))
* **desktop:** use the native Win32 handle for widget positioning ([933767d](https://github.com/puri-adityakumar/tokenwhor/commit/933767dfbb4da698bf672c24ea95fff05ca5c712))
* **desktop:** wake the first X11 frame after opening a window ([a04d629](https://github.com/puri-adityakumar/tokenwhor/commit/a04d62961ceed56bd2ae43b84c8d7aa2aac37503))
* **security:** update audited dependencies and restrict CI permissions ([89e0429](https://github.com/puri-adityakumar/tokenwhor/commit/89e0429691d095310ddb3ab617ff7ec863f063e6))
* **setup:** order enrollment retries within the reviewed storage change ([4c4d895](https://github.com/puri-adityakumar/tokenwhor/commit/4c4d89527437db0a8ec1b3e7076163642f8f780f))
* **setup:** recover damaged credentials and preserve atomic sync reports ([a8cd70c](https://github.com/puri-adityakumar/tokenwhor/commit/a8cd70c75b9b58182b8f8c853c8c260edb4e0b91))
* **setup:** retain history only after reviewing the cloud destination ([57d316d](https://github.com/puri-adityakumar/tokenwhor/commit/57d316d5a2e1d83e53427b81529813cb40ea6958))
* **sync:** fence delayed enrollment retries across server rotations ([ac2515d](https://github.com/puri-adityakumar/tokenwhor/commit/ac2515d5251eae00e5d52abbcd9b1aa1293ecea2))
* **sync:** fence writes across enrollments and preserve v1 cursors ([ab44fcd](https://github.com/puri-adityakumar/tokenwhor/commit/ab44fcdfa4fa73b30d9bfd8ffe564dfa18fed2ce))
* **sync:** serialize refresh and enrollment for each installation ([49733a0](https://github.com/puri-adityakumar/tokenwhor/commit/49733a0b2001d62d3400b09ba8c0143ca0a52644))
* **sync:** validate transport and apply remote state atomically ([4277b75](https://github.com/puri-adityakumar/tokenwhor/commit/4277b7550723993554efbc01d82e8f5fbdd1c5cc))
* **windows:** resolve the profile directory and read native smoke labels ([921fa1d](https://github.com/puri-adityakumar/tokenwhor/commit/921fa1de551cf1d898390b853c60443591f0c9b9))


### Performance

* **sync:** batch server push queries and raise CLI cloud timeouts ([c0ec92e](https://github.com/puri-adityakumar/tokenwhor/commit/c0ec92e88aba8c5218aa2bb2e95c86e6a5f977e4))


### Refactors

* **repo:** trim unused web, service, legacy, public sharing, and non-macOS tray code ([792dac8](https://github.com/puri-adityakumar/tokenwhor/commit/792dac8024103a4d6003b0cbe2e64d62ddec6753))

## Changelog

All notable changes to this project are documented here. Entries for `v0.1.0` and newer are generated automatically by `release-please`.
