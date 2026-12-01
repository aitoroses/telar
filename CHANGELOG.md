# Changelog

## [0.1.0](https://github.com/aitoroses/telar/compare/v0.1.0...v0.1.0) (2026-11-30)


### Features

* **cli:** resolve the instance from any directory; add telar use and telar context ([4fcd989](https://github.com/aitoroses/telar/commit/4fcd98990141101e2cd9e61c75cba695dbd83d1d))
* **cli:** telar status is the host view, telar query runs queries, and the host holds host.lock ([5696930](https://github.com/aitoroses/telar/commit/5696930609b6892888aec155c1e4a82660d8a134))
* **cli:** telar update writes the lock and telar check only verifies it ([7fd5b97](https://github.com/aitoroses/telar/commit/7fd5b97aa940a919e0d94a95b9d731386a65d5a1))
* **core:** a source key opens one case, and replay refuses a second ([f39ca63](https://github.com/aitoroses/telar/commit/f39ca6337113022b990651ae0680a8755bfc63fa))
* **grants:** a piece's cwd may be inside its granted state roots ([f629fe9](https://github.com/aitoroses/telar/commit/f629fe9d2ec2a82bd4bf958a3b2725c66dc8f701))
* **grants:** granted roots under state/&lt;inst&gt;/roots/ on the rebuilt [#255](https://github.com/aitoroses/telar/issues/255) ([ad17f10](https://github.com/aitoroses/telar/commit/ad17f1072164b8e0c84b1d715256aa62aab0fb36))
* **host:** the runner ref lives on the trail, so state/ is regenerable (W71 item 5) ([76e6a33](https://github.com/aitoroses/telar/commit/76e6a332288bdabe53fbbf5937447739d45a6a77))
* **js:** read.query runs a declared query on the reader's view ([c9903f3](https://github.com/aitoroses/telar/commit/c9903f3fecabdd3ada4c10aa619265393265fdda))
* **js:** read.query runs a declared query on the reader's view ([06e596a](https://github.com/aitoroses/telar/commit/06e596a984b7a5687b140793171c85c053f5e7e5))
* **release:** one release workflow: 0.1.0, install.sh, npm by trusted publishing, verify ([a802adf](https://github.com/aitoroses/telar/commit/a802adf1a84f19a2a648de3c3846880244f57076))
* **release:** the npm package is @aitoroses/telar, installed under the name telar ([56b7e68](https://github.com/aitoroses/telar/commit/56b7e68b2d931e7e4ef8b7ba418c3121fb7dcb7b))
* **scenario:** a scenario polls a source with a step ([af97019](https://github.com/aitoroses/telar/commit/af970194e10407bbbf87d9b23e0ebe5cd50697f5))
* **scenario:** world.process runs the installation's observers under stubbed processes ([4d43268](https://github.com/aitoroses/telar/commit/4d43268700ea4b82da74001f225e106decaa49c6))
* **scenario:** world.process runs the installation's observers under stubbed processes ([52b6059](https://github.com/aitoroses/telar/commit/52b60595c10508ea180264a959b2e21194340b7d))


### Bug Fixes

* **just:** explore-lock self-test warns instead of failing on Linux ([399b531](https://github.com/aitoroses/telar/commit/399b5318446d0861ae220f8cc70f8e1347e80ea6))
* **just:** explore-lock self-test warns instead of failing on Linux ([04f831a](https://github.com/aitoroses/telar/commit/04f831ae1983b7b5b43be784d604c4db8706f0b9))
* **read:** read.query reads the call's snapshot, with no newer facts ([d5a90b0](https://github.com/aitoroses/telar/commit/d5a90b00539af40dc445ba03deefab5d25163afd))
* **verify:** seat fixtures with a stub runner instead of the removed bb ([46a2a7b](https://github.com/aitoroses/telar/commit/46a2a7b488a59ff75b0a51542aef33a19082b30d))


### Reverts

* **scripts:** back out the explore-lock test barrier ([#286](https://github.com/aitoroses/telar/issues/286)) ([da1986b](https://github.com/aitoroses/telar/commit/da1986bcaa798091a08794f369737d0e975716f8))


### Miscellaneous Chores

* release 0.1.0 ([1ddc790](https://github.com/aitoroses/telar/commit/1ddc790dbfde5b3a1144ca55d5f7628b3c64bf27))
