# Changelog

## [6.62.5](https://github.com/aitoroses/telar/compare/v6.62.4...v6.62.5) (2026-12-26)


### Performance Improvements

* **core:** skip oneOf branches with incompatible kind literals ([#888](https://github.com/aitoroses/telar/issues/888)) ([3aaa19e](https://github.com/aitoroses/telar/commit/3aaa19e420f25ac7ac5bf753b94e9b51593180d7)), closes [#533](https://github.com/aitoroses/telar/issues/533)

## [6.62.4](https://github.com/aitoroses/telar/compare/v6.62.3...v6.62.4) (2026-12-26)


### Performance Improvements

* **cli:** read the inspection checkpoint while decoding historical specs ([#886](https://github.com/aitoroses/telar/issues/886)) ([6f6f648](https://github.com/aitoroses/telar/commit/6f6f648c2befdaefcbfca8a0fbae0fd2cee58904)), closes [#533](https://github.com/aitoroses/telar/issues/533)

## [6.62.3](https://github.com/aitoroses/telar/compare/v6.62.2...v6.62.3) (2026-12-26)


### Performance Improvements

* **core:** avoid materializing ignored schema children ([#884](https://github.com/aitoroses/telar/issues/884)) ([3a91ac6](https://github.com/aitoroses/telar/commit/3a91ac64506a9a142215f2081d9a63d63c5650dc))

## [6.62.2](https://github.com/aitoroses/telar/compare/v6.62.1...v6.62.2) (2026-12-25)


### Bug Fixes

* **cli:** price only the verified interview reply ([#878](https://github.com/aitoroses/telar/issues/878)) ([4d99670](https://github.com/aitoroses/telar/commit/4d99670b3b31bac1b817368997e33bddc353db4f))

## [6.62.1](https://github.com/aitoroses/telar/compare/v6.62.0...v6.62.1) (2026-12-25)


### Performance Improvements

* **cli:** reuse seat state across status rows ([#874](https://github.com/aitoroses/telar/issues/874)) ([a78a515](https://github.com/aitoroses/telar/commit/a78a5153f893ceea1859a693bb5e521b6b8fcdeb))

## [6.62.0](https://github.com/aitoroses/telar/compare/v6.61.2...v6.62.0) (2026-12-24)


### Features

* **core:** return a child result to the seat that asked ([#871](https://github.com/aitoroses/telar/issues/871)) ([825ae97](https://github.com/aitoroses/telar/commit/825ae97a3fbcf64885f0751e3e5fe7336b6dcfc7))

## [6.61.2](https://github.com/aitoroses/telar/compare/v6.61.1...v6.61.2) (2026-12-24)


### Bug Fixes

* **cli:** decode large query results in bounded batches ([#866](https://github.com/aitoroses/telar/issues/866)) ([8ad7c47](https://github.com/aitoroses/telar/commit/8ad7c47966e026970cca574e0ca7b8a341988896))

## [6.61.1](https://github.com/aitoroses/telar/compare/v6.61.0...v6.61.1) (2026-12-23)


### Bug Fixes

* **files:** read metadata relative to the directory being enumerated ([#864](https://github.com/aitoroses/telar/issues/864)) ([9393584](https://github.com/aitoroses/telar/commit/9393584ea094f11bb4a81ef1528200e65ca868a6))

## [6.61.0](https://github.com/aitoroses/telar/compare/v6.60.2...v6.61.0) (2026-12-23)


### Features

* **cli:** show the idle destination's last-step age in grouped dependency lines ([#862](https://github.com/aitoroses/telar/issues/862)) ([c34a1e2](https://github.com/aitoroses/telar/commit/c34a1e21834199c1d07a65cd7144b68478ab7e87))

## [6.60.2](https://github.com/aitoroses/telar/compare/v6.60.1...v6.60.2) (2026-12-23)


### Bug Fixes

* **cli:** keep known interview costs and distinguish client refusals ([0ac1495](https://github.com/aitoroses/telar/commit/0ac14950f9d1ec3bf83792c69c58e665ce971162))
* **cli:** keep known interview costs and distinguish client refusals ([d8b044a](https://github.com/aitoroses/telar/commit/d8b044a2c8b0b17e6dc628e07d2f4f95361634db))

## [6.60.1](https://github.com/aitoroses/telar/compare/v6.60.0...v6.60.1) (2026-12-23)


### Bug Fixes

* **scenario:** reject unknown top-level expect keys at compile time ([#856](https://github.com/aitoroses/telar/issues/856)) ([ab9c2b3](https://github.com/aitoroses/telar/commit/ab9c2b3cd2e88810020f61906a39939388de0f3c))

## [6.60.0](https://github.com/aitoroses/telar/compare/v6.59.4...v6.60.0) (2026-12-22)


### Features

* **view:** show the recorded state of idle prerequisites in grouped status lines ([#852](https://github.com/aitoroses/telar/issues/852)) ([8f62f94](https://github.com/aitoroses/telar/commit/8f62f94d5f284dc136312d776b1471134572e7bc))

## [6.59.4](https://github.com/aitoroses/telar/compare/v6.59.3...v6.59.4) (2026-12-22)


### Performance Improvements

* **cli:** prepare historical case specs in parallel for inspection ([5a978d8](https://github.com/aitoroses/telar/commit/5a978d8594e2daa578ed4377b89452c77443e800))
* **cli:** prepare historical case specs in parallel for inspection ([ea6dbd7](https://github.com/aitoroses/telar/commit/ea6dbd7a56f2332a9caed57fd44d6082b579bc28))

## [6.59.3](https://github.com/aitoroses/telar/compare/v6.59.2...v6.59.3) (2026-12-22)


### Bug Fixes

* print the delivered text after a message read receipt ([5a9df52](https://github.com/aitoroses/telar/commit/5a9df5207d638f9d186d04eec6d6e119aff6e9ce))
* print the delivered text after a message read receipt ([e0b5914](https://github.com/aitoroses/telar/commit/e0b591405678a88c67458f51a849244f72a2214c))

## [6.59.2](https://github.com/aitoroses/telar/compare/v6.59.1...v6.59.2) (2026-12-22)


### Bug Fixes

* exclude inactive escalation targets from the read dependency ([fb28331](https://github.com/aitoroses/telar/commit/fb283314c6d316ddaab2182d57fa1cefaed0b458))
* stop reciprocal unread stall notices from waking both seats repeatedly ([d7cbba1](https://github.com/aitoroses/telar/commit/d7cbba1fe05b1d3db401b2e0de914212592b47a8))
* stop reciprocal unread stall notices from waking both seats repeatedly ([0294041](https://github.com/aitoroses/telar/commit/0294041448ba03336e545595130e0b90c427c63e))

## [6.59.1](https://github.com/aitoroses/telar/compare/v6.59.0...v6.59.1) (2026-12-22)


### Performance Improvements

* **cli:** index seat activity once and surface idle status dependencies ([#841](https://github.com/aitoroses/telar/issues/841)) ([f0c5470](https://github.com/aitoroses/telar/commit/f0c5470ab09d002cc9c480228fbf177649b2eae8))

## [6.59.0](https://github.com/aitoroses/telar/compare/v6.58.0...v6.59.0) (2026-12-19)


### Features

* **cli:** continue isolated interviews across local ACP clients ([4fd0fc0](https://github.com/aitoroses/telar/commit/4fd0fc0142d4ace15c9f2fa49b5fd1d2cbb0c51b))
* **cli:** continue isolated interviews across local ACP clients ([ec859f5](https://github.com/aitoroses/telar/commit/ec859f5f41340e246f0e59b17d8669b2ead886e5))

## [6.58.0](https://github.com/aitoroses/telar/compare/v6.57.0...v6.58.0) (2026-12-19)


### Features

* **cli:** interview a closed session in isolation ([636767d](https://github.com/aitoroses/telar/commit/636767d916db4370c5e25f6efc2fc82910f6ad63))
* **cli:** interview a closed session in isolation ([da83c8d](https://github.com/aitoroses/telar/commit/da83c8d3ca2b6b7f2984e3ba0eef478f09a82834))

## [6.57.0](https://github.com/aitoroses/telar/compare/v6.56.0...v6.57.0) (2026-12-17)


### Features

* **host:** wake opted-in roles for replies and carry current role guidance ([e857b8f](https://github.com/aitoroses/telar/commit/e857b8ff4c0eca16fcc3a458e6463484d5389112))
* **host:** wake opted-in roles for replies and carry current role guidance ([f116520](https://github.com/aitoroses/telar/commit/f116520ef99eb487cd3f81dd88c398024ee20cce)), closes [#832](https://github.com/aitoroses/telar/issues/832)

## [6.56.0](https://github.com/aitoroses/telar/compare/v6.55.0...v6.56.0) (2026-12-17)


### Features

* **host:** run queued conversation submit as one paid ACP turn ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))


### Bug Fixes

* **host:** address Part 10.5 review findings ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))
* **host:** keep a deferred-exit launch conflict across guarded recovery ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))
* **host:** normalize stale working on submit claim and skip busy seats in reconcile ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))
* **host:** reconcile pending submits during busy turns and use persistent ready marker ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))
* **host:** settle a deferred background group exit once during refusal handling ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))
* **host:** stage the deferred exit with its result and classify committed work at recovery ([070096c](https://github.com/aitoroses/telar/commit/070096c2240fce0b5fc3ab20d14f410a0bccf953))

## [6.55.0](https://github.com/aitoroses/telar/compare/v6.54.13...v6.55.0) (2026-12-17)


### Features

* **scenario:** derive cases hashes for inline trail proofs ([#824](https://github.com/aitoroses/telar/issues/824)) ([b6d3b05](https://github.com/aitoroses/telar/commit/b6d3b05515cff45e3bbdd20b65181c61240111d4))

## [6.54.13](https://github.com/aitoroses/telar/compare/v6.54.12...v6.54.13) (2026-12-17)


### Performance Improvements

* move streamed scenarios into installation tests once ([#820](https://github.com/aitoroses/telar/issues/820)) ([c8c2b6f](https://github.com/aitoroses/telar/commit/c8c2b6f41b3454f5a19cbee18970b568bbb277aa))
* route native allocations through mimalloc on Linux musl ([#822](https://github.com/aitoroses/telar/issues/822)) ([7645732](https://github.com/aitoroses/telar/commit/76457320978d8fa69b2c7d7daa97068b7db1ff75))

## [6.54.12](https://github.com/aitoroses/telar/compare/v6.54.11...v6.54.12) (2026-12-17)


### Performance Improvements

* collect module imports and value exports in one parse ([#816](https://github.com/aitoroses/telar/issues/816)) ([cf10828](https://github.com/aitoroses/telar/commit/cf1082878b4414c0496c38ddc8a8ef18befaeedf))
* process pending transcript rows once per batch ([#818](https://github.com/aitoroses/telar/issues/818)) ([3d5e61b](https://github.com/aitoroses/telar/commit/3d5e61b77e0b386fc806a6990fbd73bce7446144))

## [6.54.11](https://github.com/aitoroses/telar/compare/v6.54.10...v6.54.11) (2026-12-17)


### Performance Improvements

* avoid recounting UTF-8 bytes for every decoded conversation field ([#814](https://github.com/aitoroses/telar/issues/814)) ([fb4fa00](https://github.com/aitoroses/telar/commit/fb4fa005d6c5199c39e3c9291f2ceea4a1f69c98))
* scan only newly arrived bytes for fragmented socket lines ([#812](https://github.com/aitoroses/telar/issues/812)) ([c8efae4](https://github.com/aitoroses/telar/commit/c8efae4abf44bb5c32b4e16ab395edfb22ff9abe))


### Refactoring

* measure cancellation grace and detach on one monotonic clock ([#815](https://github.com/aitoroses/telar/issues/815)) ([f0e6ab3](https://github.com/aitoroses/telar/commit/f0e6ab3940bd0ad342a754197d7cfaf94334b2a2))

## [6.54.10](https://github.com/aitoroses/telar/compare/v6.54.9...v6.54.10) (2026-12-17)


### Performance Improvements

* defer SDK type inputs until a project needs checking ([#809](https://github.com/aitoroses/telar/issues/809)) ([d54bf00](https://github.com/aitoroses/telar/commit/d54bf006d4ff4f8410339848ef934636bea7958d))

## [6.54.9](https://github.com/aitoroses/telar/compare/v6.54.8...v6.54.9) (2026-12-17)


### Performance Improvements

* **history:** reuse stamped pages for clustered transcript reads ([#805](https://github.com/aitoroses/telar/issues/805)) ([b88f13a](https://github.com/aitoroses/telar/commit/b88f13ae658e877012938a06e595b6158f1de702))

## [6.54.8](https://github.com/aitoroses/telar/compare/v6.54.7...v6.54.8) (2026-12-17)


### Performance Improvements

* share immutable trail entries across exploration branches ([#799](https://github.com/aitoroses/telar/issues/799)) ([8a333d3](https://github.com/aitoroses/telar/commit/8a333d3a1db9f83721d4d2b52471a77957c65fe7))

## [6.54.7](https://github.com/aitoroses/telar/compare/v6.54.6...v6.54.7) (2026-12-17)


### Performance Improvements

* **history:** share UTF-8 run counting across transcript budgets ([#796](https://github.com/aitoroses/telar/issues/796)) ([0b5ce91](https://github.com/aitoroses/telar/commit/0b5ce9178254cf4070abc89c316be8df9f746136))

## [6.54.6](https://github.com/aitoroses/telar/compare/v6.54.5...v6.54.6) (2026-12-17)


### Bug Fixes

* subscribe only when attach waits for a seat ([5be57ef](https://github.com/aitoroses/telar/commit/5be57ef07dd08e2b6c58f0545ccd1c107e2a0370))


### Performance Improvements

* **cli:** retain the validated installation for init role discovery ([df0c0e3](https://github.com/aitoroses/telar/commit/df0c0e318100270fcaf4ee393aa03de686af1d22))
* **core:** borrow fields and answer evidence during child admission ([#792](https://github.com/aitoroses/telar/issues/792)) ([e2d6fb7](https://github.com/aitoroses/telar/commit/e2d6fb72b53144b69f2f27aa302c88c61c307dd5))
* **core:** restrict wait queries to steps that can contribute ([7590726](https://github.com/aitoroses/telar/commit/75907262430c5b781f95b3b132666bf439ae3681))
* enumerate TOML files once before running Taplo ([49a0691](https://github.com/aitoroses/telar/commit/49a0691b5fbd872ea47bbecb73b66ce59a3e6ccd))
* **history:** scan bounded string runs and hash simple escapes in batches ([#795](https://github.com/aitoroses/telar/issues/795)) ([f141004](https://github.com/aitoroses/telar/commit/f141004949c14e6071545f2d680176a50f3bbf18))
* **host:** check admitted send hooks without booting an idle JavaScript runtime ([#794](https://github.com/aitoroses/telar/issues/794)) ([79efb64](https://github.com/aitoroses/telar/commit/79efb641eca7eab98927aa7db95dcdcf66f4d368))
* lower each shared SDK contract once per compilation ([b53500d](https://github.com/aitoroses/telar/commit/b53500d2466dec503e65ceb31112cba0f781e2f9))
* reduce repeated work across host, SDK and installation checks ([#791](https://github.com/aitoroses/telar/issues/791)) ([67e5908](https://github.com/aitoroses/telar/commit/67e59087dca1691cbbdfba4da4751a6bf0cd41b9))
* reuse the admitted installation across check scenarios ([6c8d580](https://github.com/aitoroses/telar/commit/6c8d580ff3a5bd4431a0116ec2ca94f3fdd55472))
* share a live transcript registration across focus observers ([d4adefc](https://github.com/aitoroses/telar/commit/d4adefc4038d01c3fad2911129dc824681abd866))
* wake on child exit before falling back to timed polling ([243c77c](https://github.com/aitoroses/telar/commit/243c77c5b55c92d88a431ebf6d05babeddec5ce5))

## [6.54.5](https://github.com/aitoroses/telar/compare/v6.54.4...v6.54.5) (2026-12-17)


### Performance Improvements

* share scenario admission and streamline conversation waits ([#777](https://github.com/aitoroses/telar/issues/777)) ([407148c](https://github.com/aitoroses/telar/commit/407148c06768e940690c9258cb217f7201fdbdda))

## [6.54.4](https://github.com/aitoroses/telar/compare/v6.54.3...v6.54.4) (2026-12-17)


### Performance Improvements

* shorten exploration and turn waits and isolate native event tests ([#774](https://github.com/aitoroses/telar/issues/774)) ([bc4fb30](https://github.com/aitoroses/telar/commit/bc4fb30ff552d9415845f6ee737d9c73ed441e76))

## [6.54.3](https://github.com/aitoroses/telar/compare/v6.54.2...v6.54.3) (2026-12-16)


### Performance Improvements

* **cli:** reuse deterministic section rows at the same trail boundary ([#771](https://github.com/aitoroses/telar/issues/771)) ([edc0766](https://github.com/aitoroses/telar/commit/edc0766c3573357965fd0a75814aaf30611a9156))

## [6.54.2](https://github.com/aitoroses/telar/compare/v6.54.1...v6.54.2) (2026-12-16)


### Performance Improvements

* **cli:** build both seat briefs from a single checkpoint ([#768](https://github.com/aitoroses/telar/issues/768)) ([a5215ef](https://github.com/aitoroses/telar/commit/a5215ef3b3d03fbec8416ef3e6f7b529f0ecafa8))

## [6.54.1](https://github.com/aitoroses/telar/compare/v6.54.0...v6.54.1) (2026-12-16)


### Bug Fixes

* **cli:** use the same visible history for compact and full brief sections ([#766](https://github.com/aitoroses/telar/issues/766)) ([234a2df](https://github.com/aitoroses/telar/commit/234a2dfc45adaec121865e5de75eed157df2dadd))

## [6.54.0](https://github.com/aitoroses/telar/compare/v6.53.0...v6.54.0) (2026-12-16)


### Features

* explain unmet case conditions and exhausted bounds ([#764](https://github.com/aitoroses/telar/issues/764)) ([2fc8b32](https://github.com/aitoroses/telar/commit/2fc8b32c0d9e7cf72ae85903c22ba0e2eb7d15ab))

## [6.53.0](https://github.com/aitoroses/telar/compare/v6.52.0...v6.53.0) (2026-12-16)


### Features

* **cli:** defer automatic case work through an installation query ([#762](https://github.com/aitoroses/telar/issues/762)) ([c55f370](https://github.com/aitoroses/telar/commit/c55f370f1c3360e50fa94d1f3da7932ef9bc860f))
* **cli:** stream native conversation history and seat activity with bounded storage ([#759](https://github.com/aitoroses/telar/issues/759)) ([d47e845](https://github.com/aitoroses/telar/commit/d47e845caa369f3f5c2abcf8fa043e8240e2d562)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.52.0](https://github.com/aitoroses/telar/compare/v6.51.0...v6.52.0) (2026-12-15)


### Features

* **powers:** checked U1 reservation enrollment and interrupted-creation recovery ([#748](https://github.com/aitoroses/telar/issues/748)) ([ae46c72](https://github.com/aitoroses/telar/commit/ae46c72e263898e9c04d6801bf7713822501fd22))

## [6.51.0](https://github.com/aitoroses/telar/compare/v6.50.1...v6.51.0) (2026-12-15)


### Features

* **powers:** dormant path reservations and isolated cross-grant proofs (U1) ([#735](https://github.com/aitoroses/telar/issues/735)) ([e493552](https://github.com/aitoroses/telar/commit/e49355205d639ef8acfe6d6aad1c8caae77054ca))


### Bug Fixes

* **status:** group chains by outstanding cases while a check is pending ([#743](https://github.com/aitoroses/telar/issues/743)) ([4f1cab2](https://github.com/aitoroses/telar/commit/4f1cab22c961758eef8d27f4697197d67f928f69))

## [6.50.1](https://github.com/aitoroses/telar/compare/v6.50.0...v6.50.1) (2026-12-15)


### Performance Improvements

* **test:** scope Markdown and size baseline changes to their consumers ([#738](https://github.com/aitoroses/telar/issues/738)) ([ea594af](https://github.com/aitoroses/telar/commit/ea594affddc27f5dc3bb4135cac40b3f3d9595ad))

## [6.50.0](https://github.com/aitoroses/telar/compare/v6.49.2...v6.50.0) (2026-12-15)


### Features

* **status:** summarize cases waiting on shared prerequisites ([#736](https://github.com/aitoroses/telar/issues/736)) ([4b94b23](https://github.com/aitoroses/telar/commit/4b94b236157956272b0ab2a264470f55a2fd6cbf))

## [6.49.2](https://github.com/aitoroses/telar/compare/v6.49.1...v6.49.2) (2026-12-14)


### Bug Fixes

* **powers,cli,docs:** preserve Linux watch coverage across overlapping scans, restoration and replacement ([#732](https://github.com/aitoroses/telar/issues/732)) ([93beaa6](https://github.com/aitoroses/telar/commit/93beaa62c58a7973ddbb306eaf4a96bf2c4ec14d))

## [6.49.1](https://github.com/aitoroses/telar/compare/v6.49.0...v6.49.1) (2026-12-14)


### Bug Fixes

* **powers,view,cli,docs:** report disk lower bound and tolerate scoped seat-temp watch denial ([#728](https://github.com/aitoroses/telar/issues/728)) ([a0c9d02](https://github.com/aitoroses/telar/commit/a0c9d02a728a032080f0edb26563ad691f6f31a4))

## [6.49.0](https://github.com/aitoroses/telar/compare/v6.48.3...v6.49.0) (2026-12-14)


### Features

* **conversation:** add the durable per-seat request journal ([#544](https://github.com/aitoroses/telar/issues/544) Part 10.4a) ([#707](https://github.com/aitoroses/telar/issues/707)) ([452c392](https://github.com/aitoroses/telar/commit/452c39296eb3a63dedc3e9a7c99eaa5e2d0d8bc6))
* **conversation:** admit session-bound requests with durable host refusal reports ([#544](https://github.com/aitoroses/telar/issues/544) Part 10.4b) ([#723](https://github.com/aitoroses/telar/issues/723)) ([91effc8](https://github.com/aitoroses/telar/commit/91effc850a8d99cf81308c93a4c5c997d2fe1504))

## [6.48.3](https://github.com/aitoroses/telar/compare/v6.48.2...v6.48.3) (2026-12-14)


### Bug Fixes

* **build:** check seat output directories before compiling ([#718](https://github.com/aitoroses/telar/issues/718)) ([b2f8f70](https://github.com/aitoroses/telar/commit/b2f8f7078db6436120f1b633b6b518c5463dea72))
* **conversation:** drain replies and preserve busy listeners on macOS ([#720](https://github.com/aitoroses/telar/issues/720)) ([db275c8](https://github.com/aitoroses/telar/commit/db275c83942ba6c65b4762dd730fcc4b0e878a44)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.48.2](https://github.com/aitoroses/telar/compare/v6.48.1...v6.48.2) (2026-12-14)


### Bug Fixes

* **attach:** bind resume to the recorded session across profile changes ([#715](https://github.com/aitoroses/telar/issues/715)) ([fff8601](https://github.com/aitoroses/telar/commit/fff8601de575209bc1eda2f74c98707bb9e3f012)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.48.1](https://github.com/aitoroses/telar/compare/v6.48.0...v6.48.1) (2026-12-14)


### Bug Fixes

* **attach:** distinguish seats by project or ancestor when choosing a role ([#711](https://github.com/aitoroses/telar/issues/711)) ([4a984e4](https://github.com/aitoroses/telar/commit/4a984e489befadab9260a3aae8a194e96f651638))

## [6.48.0](https://github.com/aitoroses/telar/compare/v6.47.0...v6.48.0) (2026-12-14)


### Features

* **attach:** resume an active seat by role in the terminal ([#708](https://github.com/aitoroses/telar/issues/708)) ([e3a0397](https://github.com/aitoroses/telar/commit/e3a039762471b48ab53a8fe18b8999127018fc9c))

## [6.47.0](https://github.com/aitoroses/telar/compare/v6.46.1...v6.47.0) (2026-12-14)


### Features

* **conversation:** add the authenticated conversation endpoint library ([#544](https://github.com/aitoroses/telar/issues/544) Part 10.2b-1) ([#701](https://github.com/aitoroses/telar/issues/701)) ([11fe6e3](https://github.com/aitoroses/telar/commit/11fe6e3c6124984b9a04ffd2fa9346410b2852b6))
* **conversation:** serve the conversation endpoint from telar host ([#544](https://github.com/aitoroses/telar/issues/544) Part 10.2b-2) ([#690](https://github.com/aitoroses/telar/issues/690)) ([7989724](https://github.com/aitoroses/telar/commit/79897246338b5c84e5e0524663c5b55b9c71ce59))

## [6.46.1](https://github.com/aitoroses/telar/compare/v6.46.0...v6.46.1) (2026-12-14)


### Bug Fixes

* **acp:** classify the explicit individual spend limit error as limited ([#699](https://github.com/aitoroses/telar/issues/699)) ([c5b277a](https://github.com/aitoroses/telar/commit/c5b277a8b1e147c0d193292b37332ee85fd481c8)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.46.0](https://github.com/aitoroses/telar/compare/v6.45.1...v6.46.0) (2026-12-14)


### Features

* **conversation:** add the private conversation transport and host worker ownership ([#544](https://github.com/aitoroses/telar/issues/544) Part 10.2a) ([#691](https://github.com/aitoroses/telar/issues/691)) ([b2c7dff](https://github.com/aitoroses/telar/commit/b2c7dff1aa32637da0f312071bf713985eefd907))

## [6.45.1](https://github.com/aitoroses/telar/compare/v6.45.0...v6.45.1) (2026-12-14)


### Bug Fixes

* **powers:** check the stat mode into the target RawMode for the retirement census ([#694](https://github.com/aitoroses/telar/issues/694)) ([0d35a88](https://github.com/aitoroses/telar/commit/0d35a88cf7959ab0723b55d80c8af91f908a4d1f)), closes [#692](https://github.com/aitoroses/telar/issues/692)

## [6.45.0](https://github.com/aitoroses/telar/compare/v6.44.0...v6.45.0) (2026-12-14)


### Features

* **powers:** read-only retirement selection with pinned handles and a strict census (F2.2-A) ([#692](https://github.com/aitoroses/telar/issues/692)) ([ca1b0c7](https://github.com/aitoroses/telar/commit/ca1b0c76a4c61ef63d183df495aa1e600ad9c7c0))

## [6.44.0](https://github.com/aitoroses/telar/compare/v6.43.0...v6.44.0) (2026-12-14)


### Features

* **config:** validate disposableCaches and plan disk reclamation, refused as inactive (ADR 0088) ([#686](https://github.com/aitoroses/telar/issues/686)) ([a68a811](https://github.com/aitoroses/telar/commit/a68a8117c46863938e8242d963422679cc7f74ee))


### Bug Fixes

* **acp:** classify the explicit weekly quota error as limited ([#687](https://github.com/aitoroses/telar/issues/687)) ([ae3841a](https://github.com/aitoroses/telar/commit/ae3841a6e1ad9b2055e4c09cccfa8162f67d6077)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.43.0](https://github.com/aitoroses/telar/compare/v6.42.1...v6.43.0) (2026-12-13)


### Features

* **surface:** declare conversation surfaces and the telar.conversation/1 frames (ADR 0087) ([#684](https://github.com/aitoroses/telar/issues/684)) ([3d2278c](https://github.com/aitoroses/telar/commit/3d2278cc29fe335b784931ebcd923e003f017599)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.42.1](https://github.com/aitoroses/telar/compare/v6.42.0...v6.42.1) (2026-12-13)


### Bug Fixes

* **attach:** price Claude attaches beside null detail objects and synthetic zero messages ([#682](https://github.com/aitoroses/telar/issues/682)) ([c8a1e75](https://github.com/aitoroses/telar/commit/c8a1e75471d9db6eafbf6f3f2598542d313bfed0)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.42.0](https://github.com/aitoroses/telar/compare/v6.41.2...v6.42.0) (2026-12-13)


### Features

* **attach:** price Claude terminal attaches from the held seat's worktree transcript ([#680](https://github.com/aitoroses/telar/issues/680)) ([8a7210a](https://github.com/aitoroses/telar/commit/8a7210a98f9ec6c6835798cd10d00e6066c29e06)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.41.2](https://github.com/aitoroses/telar/compare/v6.41.1...v6.41.2) (2026-12-13)


### Bug Fixes

* **host:** retire a mismatched live adapter before the next wake starts ([#675](https://github.com/aitoroses/telar/issues/675)) ([25283b1](https://github.com/aitoroses/telar/commit/25283b149b07d035bedffbc61bcf633076c25ffd)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.41.1](https://github.com/aitoroses/telar/compare/v6.41.0...v6.41.1) (2026-12-13)


### Bug Fixes

* **release:** merge the release PR when its CI completes green ([#672](https://github.com/aitoroses/telar/issues/672)) ([0b5fa63](https://github.com/aitoroses/telar/commit/0b5fa6397774f1e1567634a6e27bd1f7751cd934)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.41.0](https://github.com/aitoroses/telar/compare/v6.40.0...v6.41.0) (2026-12-13)


### Features

* **core:** childrenEndedIn counts a cancelled part replaced by a closed outcome ([#671](https://github.com/aitoroses/telar/issues/671)) ([279919c](https://github.com/aitoroses/telar/commit/279919c1b0d58de0f28b21bfb8a29db2f39a4790)), closes [#544](https://github.com/aitoroses/telar/issues/544)


### Bug Fixes

* **attach:** report failed launches on macOS ([#669](https://github.com/aitoroses/telar/issues/669)) ([fac1717](https://github.com/aitoroses/telar/commit/fac1717e84d25afc3b602e1e19328e16c4ac8a20)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **release:** refactor commits cut a release ([#666](https://github.com/aitoroses/telar/issues/666)) ([c3acb36](https://github.com/aitoroses/telar/commit/c3acb3662fa8e4bc37417397bcf1cfdc9e196985)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **view:** show a withdrawn or cancelled case as cancelled ([#668](https://github.com/aitoroses/telar/issues/668)) ([e41303b](https://github.com/aitoroses/telar/commit/e41303bfb268a9757666533c4c52e93dba73d761)), closes [#544](https://github.com/aitoroses/telar/issues/544)


### Performance Improvements

* **files:** bound concurrent directory scans for status ([#670](https://github.com/aitoroses/telar/issues/670)) ([e16aab8](https://github.com/aitoroses/telar/commit/e16aab88bd83e6e3a0888bcba81e5c8aa6bc7e26))

## [6.40.0](https://github.com/aitoroses/telar/compare/v6.39.0...v6.40.0) (2026-12-13)


### Features

* **host:** ACP runtime:start receives the seat's debts ([#664](https://github.com/aitoroses/telar/issues/664)) ([75dd937](https://github.com/aitoroses/telar/commit/75dd9379ca3035f77db7633ab11a579841550516)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.39.0](https://github.com/aitoroses/telar/compare/v6.38.1...v6.39.0) (2026-12-13)


### Features

* **host:** one host retry for an idle ACP seat that owes a debt, then its stuck notice ([#660](https://github.com/aitoroses/telar/issues/660)) ([e87cabb](https://github.com/aitoroses/telar/commit/e87cabbf77e0db807cefd166898dac21325efe67)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.38.1](https://github.com/aitoroses/telar/compare/v6.38.0...v6.38.1) (2026-12-13)


### Bug Fixes

* **status:** yourTurn only when a manual role owes an answer ([#661](https://github.com/aitoroses/telar/issues/661)) ([a0833bc](https://github.com/aitoroses/telar/commit/a0833bcb2706c66d19e51fcc502dde7c5a0b83d0)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.38.0](https://github.com/aitoroses/telar/compare/v6.37.0...v6.38.0) (2026-12-13)


### Features

* **host:** stage collected ACP results before resolving them ([#544](https://github.com/aitoroses/telar/issues/544) R2c) ([#655](https://github.com/aitoroses/telar/issues/655)) ([8a483a5](https://github.com/aitoroses/telar/commit/8a483a5a28eadc3975e3c0c6ed7c0ab986d241c3))

## [6.37.0](https://github.com/aitoroses/telar/compare/v6.36.0...v6.37.0) (2026-12-13)


### Features

* **host:** settle staged ACP results exactly once ([#544](https://github.com/aitoroses/telar/issues/544) R2b) ([#654](https://github.com/aitoroses/telar/issues/654)) ([c431e42](https://github.com/aitoroses/telar/commit/c431e42508b162ee63e306d8065d1e47edb9e0d8))

## [6.36.0](https://github.com/aitoroses/telar/compare/v6.35.4...v6.36.0) (2026-12-13)


### Features

* **host:** read staged ACP completions as a per-seat barrier ([#544](https://github.com/aitoroses/telar/issues/544) R2a) ([#653](https://github.com/aitoroses/telar/issues/653)) ([c956ed1](https://github.com/aitoroses/telar/commit/c956ed1f11fb39b939239700e47646e96c0a6a14))

## [6.35.4](https://github.com/aitoroses/telar/compare/v6.35.3...v6.35.4) (2026-12-13)


### Bug Fixes

* **attach,acp:** stamp attach release at exit and price 1-hour cache writes ([#650](https://github.com/aitoroses/telar/issues/650)) ([496050a](https://github.com/aitoroses/telar/commit/496050af80cf30d9d36abb7bfdf623d25bb39f1e)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.35.3](https://github.com/aitoroses/telar/compare/v6.35.2...v6.35.3) (2026-12-13)


### Bug Fixes

* **host:** telar host --all stops in order on SIGTERM ([#648](https://github.com/aitoroses/telar/issues/648)) ([302bc27](https://github.com/aitoroses/telar/commit/302bc278aaaad91837787c8cb9e0870be7482157)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.35.2](https://github.com/aitoroses/telar/compare/v6.35.1...v6.35.2) (2026-12-13)


### Bug Fixes

* **host:** recover legacy ACP turns exactly once through one slot-checked exit and recovery gate ([#642](https://github.com/aitoroses/telar/issues/642)) ([1ba56fc](https://github.com/aitoroses/telar/commit/1ba56fc410305f4253db1104e6b5903efbca3389)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.35.1](https://github.com/aitoroses/telar/compare/v6.35.0...v6.35.1) (2026-12-13)


### Bug Fixes

* **cli:** telar attach opens the trail with the installation's plugins ([#645](https://github.com/aitoroses/telar/issues/645)) ([9a9bf48](https://github.com/aitoroses/telar/commit/9a9bf48c4d8828c7aa787044373c2912244a5b62)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.35.0](https://github.com/aitoroses/telar/compare/v6.34.0...v6.35.0) (2026-12-13)


### Features

* **sdk,cli:** runtime:resume-cmd gets the held seat and a read+roots context ([#544](https://github.com/aitoroses/telar/issues/544) Part 9 P2) ([#643](https://github.com/aitoroses/telar/issues/643)) ([3954dd3](https://github.com/aitoroses/telar/commit/3954dd30cddf123eb0c8212ed65db221c1a51cfd))

## [6.34.0](https://github.com/aitoroses/telar/compare/v6.33.0...v6.34.0) (2026-12-13)


### Features

* **cli,sdk:** telar status --surface prints one instance's inbox ([#544](https://github.com/aitoroses/telar/issues/544) Part 9 P1) ([#640](https://github.com/aitoroses/telar/issues/640)) ([9cba8d4](https://github.com/aitoroses/telar/commit/9cba8d4dab2f3c828e189ab7fc5ac8279d21dcd0))

## [6.33.0](https://github.com/aitoroses/telar/compare/v6.32.2...v6.33.0) (2026-12-12)


### Features

* **core,cli,view,store:** telar reply answers an open telar ask question ([#635](https://github.com/aitoroses/telar/issues/635)) ([055c136](https://github.com/aitoroses/telar/commit/055c136c85a9a7d3c33fe92422a4ebe2094ff3aa)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.32.2](https://github.com/aitoroses/telar/compare/v6.32.1...v6.32.2) (2026-12-12)


### Bug Fixes

* **host:** stop paid ACP wakes after an idle turn on unchanged work ([#636](https://github.com/aitoroses/telar/issues/636)) ([d8f7eac](https://github.com/aitoroses/telar/commit/d8f7eac6cbe9924657932cbb36c227781c769ef3)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.32.1](https://github.com/aitoroses/telar/compare/v6.32.0...v6.32.1) (2026-12-12)


### Bug Fixes

* **host:** one-shot hosts prove parked adapter exit before releasing host.lock ([#631](https://github.com/aitoroses/telar/issues/631)) ([661b1e9](https://github.com/aitoroses/telar/commit/661b1e91941f508d1c90a5bc6ba28a0d4dbb6586)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.32.0](https://github.com/aitoroses/telar/compare/v6.31.3...v6.32.0) (2026-12-12)


### Features

* **acp:** live mode keeps one host-owned adapter open between turns ([#628](https://github.com/aitoroses/telar/issues/628)) ([a27af50](https://github.com/aitoroses/telar/commit/a27af50bb862f2c0688e5b5b96cfdbe1e6028aae)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.31.3](https://github.com/aitoroses/telar/compare/v6.31.2...v6.31.3) (2026-12-12)


### Bug Fixes

* **acp:** a runtime seat reads the installation release from the host's cache ([#625](https://github.com/aitoroses/telar/issues/625)) ([59196ff](https://github.com/aitoroses/telar/commit/59196ff1a9e78b7640861b13f256668ab30c9efe)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **host:** a host pass never blocks on a running ACP turn ([#627](https://github.com/aitoroses/telar/issues/627)) ([517757e](https://github.com/aitoroses/telar/commit/517757e1a80ca8ee79d9935fc3c84daee16c1de9))

## [6.31.2](https://github.com/aitoroses/telar/compare/v6.31.1...v6.31.2) (2026-12-12)


### Bug Fixes

* **host:** an ACP turn cancelled after its seat answered is recorded as done ([#623](https://github.com/aitoroses/telar/issues/623)) ([6f40cc2](https://github.com/aitoroses/telar/commit/6f40cc2fae3586a0d411d71c24e36014444a6053)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.31.1](https://github.com/aitoroses/telar/compare/v6.31.0...v6.31.1) (2026-12-12)


### Bug Fixes

* **acp:** the fatal drain detaches a worker stalled in a hook write ([#619](https://github.com/aitoroses/telar/issues/619)) ([477cc31](https://github.com/aitoroses/telar/commit/477cc31ae1b3a6170a6b62753144ea290c87c6ce)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **attach:** fail on a missing resume executable and keep native stderr ([#621](https://github.com/aitoroses/telar/issues/621)) ([7af2f06](https://github.com/aitoroses/telar/commit/7af2f06611fa3c640065c2f17134946534d75b2f)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.31.0](https://github.com/aitoroses/telar/compare/v6.30.0...v6.31.0) (2026-12-12)


### Features

* **attach:** telar attach holds a seat on the terminal surface ([#617](https://github.com/aitoroses/telar/issues/617)) ([d5f652d](https://github.com/aitoroses/telar/commit/d5f652d716111c7e840c9825ffdca39fab738311)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.30.0](https://github.com/aitoroses/telar/compare/v6.29.0...v6.30.0) (2026-12-12)


### Features

* **acp:** the host pass tears down a stalled ACP turn after the cancel grace ([#616](https://github.com/aitoroses/telar/issues/616)) ([6c1e650](https://github.com/aitoroses/telar/commit/6c1e65036f74079fc8a5222c0db7f6a01cd024cf)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.29.0](https://github.com/aitoroses/telar/compare/v6.28.0...v6.29.0) (2026-12-12)


### Features

* **acp:** run ACP turns off the host pass, with a per-profile turn deadline ([#612](https://github.com/aitoroses/telar/issues/612)) ([5397365](https://github.com/aitoroses/telar/commit/539736576c2f8080c19eaf75620db93da4ab2358)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **lint:** enforce shrink-only 1000-line file-size ratchet in telar-source-check ([#613](https://github.com/aitoroses/telar/issues/613)) ([04ce41f](https://github.com/aitoroses/telar/commit/04ce41fbd3df6a41544b74ffb260db9bf37c685e))

## [6.28.0](https://github.com/aitoroses/telar/compare/v6.27.0...v6.28.0) (2026-12-12)


### Features

* **cli:** guard reviewed suspension with proof of turn exit ([785647d](https://github.com/aitoroses/telar/commit/785647d2cb49025602d4bf722a032b704af39c87))
* **cli:** require review and confirmed exit before turn suspension ([5ec209e](https://github.com/aitoroses/telar/commit/5ec209e735d24442c953369349cada2666db92b4))
* expire work order and explain slot admission by seat ([6b71608](https://github.com/aitoroses/telar/commit/6b7160828b752e0a93fb82a453689abfcf1cea3e))
* **runtime:** acquire a shared lease before each ACP attempt ([8b18d8c](https://github.com/aitoroses/telar/commit/8b18d8ccacbf85775d1fe9997d68d1bd4e7dd3c0))
* **sdk,cli:** add SurfacePlugin port and terminal surface ([#544](https://github.com/aitoroses/telar/issues/544) Part 7a) ([#606](https://github.com/aitoroses/telar/issues/606)) ([3424b08](https://github.com/aitoroses/telar/commit/3424b088db123224867cc736e591077c1ff6a531))
* **std:** observe shared quota and authorize bounded turn reservations ([40b1183](https://github.com/aitoroses/telar/commit/40b118321ce5717ef37cf619f9560fd7d5698138))

## [6.27.0](https://github.com/aitoroses/telar/compare/v6.26.0...v6.27.0) (2026-12-12)


### Features

* **core:** order eligible cases and seat debts through authorized answers ([0c96ae4](https://github.com/aitoroses/telar/commit/0c96ae4fbcc04ffc9518f266de851b8a0718ceb2)), closes [#599](https://github.com/aitoroses/telar/issues/599)
* **core:** order eligible cases and shared seat debts by authorized answers ([f338ab1](https://github.com/aitoroses/telar/commit/f338ab1f0049f7ba65428a3483f572e182a3dfe3))
* **core:** reserve openings for ranked cases inside slot limits ([6944ff5](https://github.com/aitoroses/telar/commit/6944ff5bbe720a178940198eab057300d29b42f8))
* **core:** reserve openings for ranked cases inside slot limits ([66aecdb](https://github.com/aitoroses/telar/commit/66aecdb605d9dd319a3a8e094bc84d3d5829a7ec)), closes [#599](https://github.com/aitoroses/telar/issues/599)
* **std:** validate qualified issue references and work targets ([e9f3f6f](https://github.com/aitoroses/telar/commit/e9f3f6fcbf2a35ce7716c901e107c4b3ed1f8e7c))
* **std:** validate qualified issue references and work targets ([3fe997f](https://github.com/aitoroses/telar/commit/3fe997f09a9697372aff44a7a5ebd0924b226b34)), closes [#599](https://github.com/aitoroses/telar/issues/599)

## [6.26.0](https://github.com/aitoroses/telar/compare/v6.25.0...v6.26.0) (2026-12-12)


### Features

* **cli:** read shell completion from EngineCheckpoint and delete old case projection ([#596](https://github.com/aitoroses/telar/issues/596)) ([7d7478d](https://github.com/aitoroses/telar/commit/7d7478d51c519c116f87dacade4f6711d692abe5)), closes [#534](https://github.com/aitoroses/telar/issues/534)

## [6.25.0](https://github.com/aitoroses/telar/compare/v6.24.0...v6.25.0) (2026-12-12)


### Features

* **acp:** live-handle process-group lifetime, runtime:end, and promptPrefix ([#593](https://github.com/aitoroses/telar/issues/593)) ([bf29ce9](https://github.com/aitoroses/telar/commit/bf29ce92be5a7a2e7df4d129492a438086b608b8)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.24.0](https://github.com/aitoroses/telar/compare/v6.23.0...v6.24.0) (2026-12-12)


### Features

* **cli:** read cases and status from EngineCheckpoint ([#591](https://github.com/aitoroses/telar/issues/591)) ([bdeda91](https://github.com/aitoroses/telar/commit/bdeda914492842cfded7a7a15217a87c7fd4ff47)), closes [#533](https://github.com/aitoroses/telar/issues/533)

## [6.23.0](https://github.com/aitoroses/telar/compare/v6.22.0...v6.23.0) (2026-12-12)


### Features

* **cli,sdk:** harden mixed legacy-runner and ACP profile seating ([#590](https://github.com/aitoroses/telar/issues/590)) ([b11e8e1](https://github.com/aitoroses/telar/commit/b11e8e1da79431f91dd680c6d86295e209f42d54)), closes [#544](https://github.com/aitoroses/telar/issues/544)
* **cli:** harden persistent multi-case ACP seats and cost attribution ([#588](https://github.com/aitoroses/telar/issues/588)) ([38dea76](https://github.com/aitoroses/telar/commit/38dea761222ad07ee9fb81a6c17326615cf3a4f2))

## [6.22.0](https://github.com/aitoroses/telar/compare/v6.21.0...v6.22.0) (2026-12-12)


### Features

* **std,cli,sdk:** add ordered profile failover on limited turns ([#583](https://github.com/aitoroses/telar/issues/583)) ([bee5a95](https://github.com/aitoroses/telar/commit/bee5a9514d3eb59df7a7a68fc7a515865b9af207)), closes [#544](https://github.com/aitoroses/telar/issues/544)

## [6.21.0](https://github.com/aitoroses/telar/compare/v6.20.0...v6.21.0) (2026-12-12)


### Features

* **powers,std,view,cli,sdk:** add telar ask verb, ACP ask cancellation, and User inbox ([#584](https://github.com/aitoroses/telar/issues/584)) ([2d7d811](https://github.com/aitoroses/telar/commit/2d7d811e6e5332598d4870329f1bdb0e55e523a2))

## [6.20.0](https://github.com/aitoroses/telar/compare/v6.19.0...v6.20.0) (2026-12-12)


### Features

* **cli,sdk:** add per-seat workspace roots, owner sweep, and capped shared caches ([#582](https://github.com/aitoroses/telar/issues/582)) ([8472835](https://github.com/aitoroses/telar/commit/8472835b394fc411e5e8104ee1c5a65b29c3c0d4))

## [6.19.0](https://github.com/aitoroses/telar/compare/v6.18.0...v6.19.0) (2026-12-12)


### Features

* **core,powers,cli,sdk:** add RuntimePlugin port and ACP turn-mode host runtime ([#580](https://github.com/aitoroses/telar/issues/580)) ([891e449](https://github.com/aitoroses/telar/commit/891e449be558deec7dc95722404bd991834196dc))
* **powers,cli,sdk:** contain seat teardown to files grants and clean closed-seat state ([#578](https://github.com/aitoroses/telar/issues/578)) ([871f488](https://github.com/aitoroses/telar/commit/871f488f88ad3853acd483c6c7a8f4c10f875a5a))

## [6.18.0](https://github.com/aitoroses/telar/compare/v6.17.0...v6.18.0) (2026-12-12)


### Features

* **core,cli:** record invalid advisory check args as failed advisory verdict ([#577](https://github.com/aitoroses/telar/issues/577)) ([15b44ce](https://github.com/aitoroses/telar/commit/15b44ce5f4dc4e4c360cc88ba7b1bfb9b13b7f7f))
* **store,scenario,cli,std:** add query cache, checkpointed read models, and host-cost telemetry ([#565](https://github.com/aitoroses/telar/issues/565)) ([e78ed9c](https://github.com/aitoroses/telar/commit/e78ed9cc059114dfd6a7e1d2aeddc12cf319703c))

## [6.17.0](https://github.com/aitoroses/telar/compare/v6.16.0...v6.17.0) (2026-12-11)


### Features

* **cli,host:** reuse live engine session and skip idle runner polls ([#564](https://github.com/aitoroses/telar/issues/564)) ([459c8d5](https://github.com/aitoroses/telar/commit/459c8d515acaf3e3e16ce15fffd8bc6d7b8b808c))

## [6.16.0](https://github.com/aitoroses/telar/compare/v6.15.1...v6.16.0) (2026-12-11)


### Features

* **core,view,sdk:** add evidence-gated class delegation and authorization links ([#553](https://github.com/aitoroses/telar/issues/553)) ([f05efc8](https://github.com/aitoroses/telar/commit/f05efc85805c06cabe6fb39b369058ddcd9c790c))
* **host,std:** keep runner poll state out of seat-bound trail facts ([#556](https://github.com/aitoroses/telar/issues/556)) ([3b28be4](https://github.com/aitoroses/telar/commit/3b28be4f7c35794f92a41d180f6c439be4fe9ac3))

## [6.15.1](https://github.com/aitoroses/telar/compare/v6.15.0...v6.15.1) (2026-12-11)


### Performance Improvements

* **cli:** scope tsrs diagnostics to /team/, cache stripped SDK JS, defer module strip ([#572](https://github.com/aitoroses/telar/issues/572)) ([f244aad](https://github.com/aitoroses/telar/commit/f244aada718bb04c3d8b4c8f4b789a20059376b0))
* **core,cli:** narrow tsrs lib to ES2023, deduplicate replay passes, share CLI test cache ([#570](https://github.com/aitoroses/telar/issues/570)) ([31a1f0a](https://github.com/aitoroses/telar/commit/31a1f0a7314a237a70a8dd79aa902afbfb51b7b1))

## [6.15.0](https://github.com/aitoroses/telar/compare/v6.14.1...v6.15.0) (2026-12-11)


### Features

* **core,scenario,view,cli,sdk:** add advisory checks without gating ([#552](https://github.com/aitoroses/telar/issues/552)) ([0c405f1](https://github.com/aitoroses/telar/commit/0c405f13614b9ad92aedf396d99536b432e71859))
* **core,view,cli:** show awaiting-user items as one plain line ([#555](https://github.com/aitoroses/telar/issues/555)) ([84bcb5a](https://github.com/aitoroses/telar/commit/84bcb5a17c14b93f1ea896ef3bd6291a95b7f711)), closes [#532](https://github.com/aitoroses/telar/issues/532)


### Bug Fixes

* **host:** deduplicate pre-existing wake-failed notices and test 503 recovery ([#558](https://github.com/aitoroses/telar/issues/558)) ([959d4df](https://github.com/aitoroses/telar/commit/959d4df5403fffc93e5bb2f4ecbe4c3eadc7b975))


### Performance Improvements

* **ci,test:** drop zero-doctest rebuild, parallelize lint/hygiene/outside, share CLI test cache ([#569](https://github.com/aitoroses/telar/issues/569)) ([3d109f0](https://github.com/aitoroses/telar/commit/3d109f0206d49c93d445aad2fd75e1cc4427b709))
* **core,scenario,cli:** eliminate replay, JCS, debt, and host-admit waste (iter 2) ([#567](https://github.com/aitoroses/telar/issues/567)) ([f8dd32e](https://github.com/aitoroses/telar/commit/f8dd32e7fb7aa107f1c41942671f27b2ca8c3c7a))

## [6.14.1](https://github.com/aitoroses/telar/compare/v6.14.0...v6.14.1) (2026-12-11)


### Performance Improvements

* **ci:** diff-scope and parallelize script checks and test harness ([#560](https://github.com/aitoroses/telar/issues/560)) ([0e74c1f](https://github.com/aitoroses/telar/commit/0e74c1f87a96693b825be50954312dd91450cc46))

## [6.14.0](https://github.com/aitoroses/telar/compare/v6.13.0...v6.14.0) (2026-12-11)


### Features

* **lint:** refuse wall-clock waits and elapsed-time asserts in tests ([#554](https://github.com/aitoroses/telar/issues/554)) ([7eac13d](https://github.com/aitoroses/telar/commit/7eac13debd2b3057710229f90fb645216fea2a37))

## [6.13.0](https://github.com/aitoroses/telar/compare/v6.12.0...v6.13.0) (2026-12-11)


### Features

* **core,host,view:** attribute shared and unbound turns in case cost ([#551](https://github.com/aitoroses/telar/issues/551)) ([43225e7](https://github.com/aitoroses/telar/commit/43225e7db4297d677a5a9f7dca8890e200212014))
* **observe,cli:** support non-fault waiting reasons on pending checks ([#557](https://github.com/aitoroses/telar/issues/557)) ([034346b](https://github.com/aitoroses/telar/commit/034346be50308d97538dfb4bd2adf2abee8b7b89))
* **powers,view,cli:** report installation disk usage and budget in telar status ([#547](https://github.com/aitoroses/telar/issues/547)) ([69c46d7](https://github.com/aitoroses/telar/commit/69c46d7d396eacef443bf98442035d9e5c0dd0c5))

## [6.12.0](https://github.com/aitoroses/telar/compare/v6.11.0...v6.12.0) (2026-12-11)


### Features

* **core,store,cli:** add versioned engine checkpoint and incremental open ([#545](https://github.com/aitoroses/telar/issues/545)) ([58cabd7](https://github.com/aitoroses/telar/commit/58cabd76a8ec3e272984c2b6c8ed5388b9c49e01))

## [6.11.0](https://github.com/aitoroses/telar/compare/v6.10.0...v6.11.0) (2026-12-11)


### Features

* **cli,sdk,std:** add install:warn hook and waived-findings std view ([#541](https://github.com/aitoroses/telar/issues/541)) ([113d7db](https://github.com/aitoroses/telar/commit/113d7dbc52f33c5387ed133eb490b964533bfdfc))
* **host,spec:** add configurable runner wake and poll call budgets ([#542](https://github.com/aitoroses/telar/issues/542)) ([7e082ab](https://github.com/aitoroses/telar/commit/7e082abec63fefb021059f1307087a00fa2baf6d))
* **host,view:** back off failing runners and surface once in status ([#540](https://github.com/aitoroses/telar/issues/540)) ([c5abe72](https://github.com/aitoroses/telar/commit/c5abe7204915c45f4e34f02d1b69a6b98ab0da08))

## [6.10.0](https://github.com/aitoroses/telar/compare/v6.9.1...v6.10.0) (2026-12-11)


### Features

* **runner:** treat RUNNER_ALREADY_ENDED as settled on runner:end ([#539](https://github.com/aitoroses/telar/issues/539)) ([76e400a](https://github.com/aitoroses/telar/commit/76e400aa0a357b23d5f001facf39b6f8fde5fd83))

## [6.9.1](https://github.com/aitoroses/telar/compare/v6.9.0...v6.9.1) (2026-12-10)


### Bug Fixes

* **core,view:** treat messages on closed children with open parents as actionable ([#537](https://github.com/aitoroses/telar/issues/537)) ([0878cd3](https://github.com/aitoroses/telar/commit/0878cd3095352bf3d868b4672beb2537e9ea8b51))

## [6.9.0](https://github.com/aitoroses/telar/compare/v6.8.0...v6.9.0) (2026-12-10)


### Features

* **core:** support multi-state ended-in and any-ended-in children needs ([#525](https://github.com/aitoroses/telar/issues/525)) ([702623f](https://github.com/aitoroses/telar/commit/702623fc25c9304407b2c94debd4979bb63806e7))

## [6.8.0](https://github.com/aitoroses/telar/compare/v6.7.0...v6.8.0) (2026-12-10)


### Features

* **host:** require two consecutive observer failures before marking a gate broken ([#523](https://github.com/aitoroses/telar/issues/523)) ([763b8be](https://github.com/aitoroses/telar/commit/763b8beb5d0df099cd26a3e2690e5f1b00037591))
* **view:** unify case age across views and fold spec moves and time visits ([#520](https://github.com/aitoroses/telar/issues/520)) ([58c3845](https://github.com/aitoroses/telar/commit/58c38451e0bcbca65dde7b68abb5f44d1e8f9837))


### Bug Fixes

* **watch:** wake on WAL close-write, stabilize seq on re-read, and remove wall-clock tests ([#522](https://github.com/aitoroses/telar/issues/522)) ([a34f83d](https://github.com/aitoroses/telar/commit/a34f83d86604421d2f66f771eb5165cc84aaffe4))


### Performance Improvements

* **show:** serve compact telar show from one SeatProjection without full trail replay ([#519](https://github.com/aitoroses/telar/issues/519)) ([f9809d8](https://github.com/aitoroses/telar/commit/f9809d8cd09081e54249e5303d6fd67434a35f6c))

## [6.7.0](https://github.com/aitoroses/telar/compare/v6.6.0...v6.7.0) (2026-12-10)


### Features

* **view:** show lower-bound costs, clean wait labels, and fold optional steps and check links ([#517](https://github.com/aitoroses/telar/issues/517)) ([ea7fdae](https://github.com/aitoroses/telar/commit/ea7fdae01f0f67f79969402966d159f38ee8eb3f))

## [6.6.0](https://github.com/aitoroses/telar/compare/v6.5.0...v6.6.0) (2026-12-10)


### Features

* unify turn and progress across views, add idle status, and count running age from turn start ([#513](https://github.com/aitoroses/telar/issues/513)) ([8d3e7bd](https://github.com/aitoroses/telar/commit/8d3e7bd7d867673f6c30beb8d0c1616e910ab416))

## [6.5.0](https://github.com/aitoroses/telar/compare/v6.4.0...v6.5.0) (2026-12-10)


### Features

* unify gate faults with one-pass handoff and path-independent GitHub auth ([#512](https://github.com/aitoroses/telar/issues/512)) ([ec2ec73](https://github.com/aitoroses/telar/commit/ec2ec731190bbd92a7c320cddc3416ecac995208))

## [6.4.0](https://github.com/aitoroses/telar/compare/v6.3.1...v6.4.0) (2026-12-09)


### Features

* add ArgValue::Case(CaseField::Id) ({"$case": "id"}) and currentCase.id ([#508](https://github.com/aitoroses/telar/issues/508)) ([9533e05](https://github.com/aitoroses/telar/commit/9533e051b1affa22d0e4d9b8e7a5a75bfa4a8320))
* add built-in github:token bearer secret reference ([#511](https://github.com/aitoroses/telar/issues/511)) ([c991d91](https://github.com/aitoroses/telar/commit/c991d91764ecd1cf5a3c07e499f42edefd59400c))
* run latest installation test suite in check-guild ([#506](https://github.com/aitoroses/telar/issues/506)) ([50bb894](https://github.com/aitoroses/telar/commit/50bb89463ef38bdebb2dd9c83c2a6fea61cd7c4b))


### Bug Fixes

* carry active waits across spec moves and record true wait-clear causes ([#509](https://github.com/aitoroses/telar/issues/509)) ([05927a1](https://github.com/aitoroses/telar/commit/05927a13e757952869fff7a195fa7b055458cab8))
* scope check-guild to compatibility subset with per-step timeouts ([#510](https://github.com/aitoroses/telar/issues/510)) ([21b51a2](https://github.com/aitoroses/telar/commit/21b51a2c12c46b2dda859ef29dc9ac87d1a3c43a))


### Performance Improvements

* **core,store:** add seat-scoped projection for show view ([#505](https://github.com/aitoroses/telar/issues/505)) ([bfa9f67](https://github.com/aitoroses/telar/commit/bfa9f6703a9e443a54b2f7f58de3ae8cc71b56bf))

## [6.3.1](https://github.com/aitoroses/telar/compare/v6.3.0...v6.3.1) (2026-12-09)


### Bug Fixes

* post pr-title commit status before merging release PRs ([#503](https://github.com/aitoroses/telar/issues/503)) ([b198316](https://github.com/aitoroses/telar/commit/b19831636d670fb59a848fdfba62323dcd1238d4))

## [6.3.0](https://github.com/aitoroses/telar/compare/v6.2.0...v6.3.0) (2026-12-09)


### Features

* add --watch, TTY-only OSC 8 links, dynamic completion, and drive-telar quickstart ([#496](https://github.com/aitoroses/telar/issues/496)) ([62f44c6](https://github.com/aitoroses/telar/commit/62f44c6e75a87da9baa7481f5df8ef2f35c5455a))

## [6.2.0](https://github.com/aitoroses/telar/compare/v6.1.0...v6.2.0) (2026-12-09)


### Features

* add optional timeoutMs to world process requests ([#498](https://github.com/aitoroses/telar/issues/498)) ([8d6341a](https://github.com/aitoroses/telar/commit/8d6341a0dae83109a7d5896ae99f08d796969dae))

## [6.1.0](https://github.com/aitoroses/telar/compare/v6.0.0...v6.1.0) (2026-12-09)


### Features

* allow openChild to attach under nearest open ancestor protocol ([#497](https://github.com/aitoroses/telar/issues/497)) ([042d84a](https://github.com/aitoroses/telar/commit/042d84a0412597f2d8cb8a2d7d3176a0a2e52b29))

## [6.0.0](https://github.com/aitoroses/telar/compare/v5.0.3...v6.0.0) (2026-12-09)


### ⚠ BREAKING CHANGES

* switch status to telar.status/2 and case-centred views ([#491](https://github.com/aitoroses/telar/issues/491))

### Features

* switch status to telar.status/2 and case-centred views ([#491](https://github.com/aitoroses/telar/issues/491)) ([881ea21](https://github.com/aitoroses/telar/commit/881ea210315cfa821dc305dc9e8fabf8b5e3da06))

## [5.0.3](https://github.com/aitoroses/telar/compare/v5.0.2...v5.0.3) (2026-12-09)


### Bug Fixes

* report check-guild commit status on workflow_dispatch and gate release PR merge ([#493](https://github.com/aitoroses/telar/issues/493)) ([c739abd](https://github.com/aitoroses/telar/commit/c739abd8c6e43d0eef086d2d3d20c3575860f271))

## [5.0.2](https://github.com/aitoroses/telar/compare/v5.0.1...v5.0.2) (2026-12-09)


### Bug Fixes

* retry transient wake failures and deliver every stuck notice to a seat ([#490](https://github.com/aitoroses/telar/issues/490)) ([0f7cf5f](https://github.com/aitoroses/telar/commit/0f7cf5f460d7b3f08f7016da74a99a3aa5852330))

## [5.0.1](https://github.com/aitoroses/telar/compare/v5.0.0...v5.0.1) (2026-12-09)


### Bug Fixes

* serialize stuck-notice replies in local SQLite store ([#486](https://github.com/aitoroses/telar/issues/486)) ([959c019](https://github.com/aitoroses/telar/commit/959c01912907c02019c8e1b091abd0b9c8081377))

## [5.0.0](https://github.com/aitoroses/telar/compare/v4.2.0...v5.0.0) (2026-12-09)


### ⚠ BREAKING CHANGES

* Removes defineQuery, Query, bindQuery, decodeQueryRows, QueryError, checkQuery, QueryFixture, DefineInstallationInput.queries, and TrailProof.query in favor of defineView, View, bindView, decodeViewRows, ViewError, checkView, ViewFixture, DefineInstallationInput.views, and TrailProof.view.

### Features

* named slots with host-configured capacities and re-entry priority ([#480](https://github.com/aitoroses/telar/issues/480)) ([22ed827](https://github.com/aitoroses/telar/commit/22ed827fa9b5b265a2ac7d371941bf0c7328d6b8))
* protocol display/brief declarations and telar.show/2 ([#484](https://github.com/aitoroses/telar/issues/484)) ([d7a75e0](https://github.com/aitoroses/telar/commit/d7a75e06e50142aaf0447918a92d2bd7f32d70df))
* replace defineQuery with defineView, column roles, and telar.view/1 rendering ([#479](https://github.com/aitoroses/telar/issues/479)) ([0202cd5](https://github.com/aitoroses/telar/commit/0202cd5a5f406924acae2085854cd9e24e803825))
* replace digest nudging with CaseProgress, Turn wakes, and stuck escalation ([#483](https://github.com/aitoroses/telar/issues/483)) ([2c21945](https://github.com/aitoroses/telar/commit/2c21945ddd38d63e8ffdbae4a9c11fc8463dd694))


### Bug Fixes

* restore deprecated Query API beside View API ([#485](https://github.com/aitoroses/telar/issues/485)) ([00b73b1](https://github.com/aitoroses/telar/commit/00b73b15049b4cad174fb5bd3d94c25e1444759c))

## [4.2.0](https://github.com/aitoroses/telar/compare/v4.1.0...v4.2.0) (2026-12-09)


### Features

* add engine-native wait-for with cycle rejection and protocol-level withdraw ([#473](https://github.com/aitoroses/telar/issues/473)) ([99c1813](https://github.com/aitoroses/telar/commit/99c1813f319d08f1267b108af7d446994e021874))


### Bug Fixes

* **release:** query REST pulls instead of Search-backed gh pr list ([#477](https://github.com/aitoroses/telar/issues/477)) ([434196d](https://github.com/aitoroses/telar/commit/434196d1ba5fb7508e8b2314793c4ce553a3c034))

## [4.1.0](https://github.com/aitoroses/telar/compare/v4.0.0...v4.1.0) (2026-12-09)


### Features

* **actions:** attach case read view to action:run in host, test, and explore ([#474](https://github.com/aitoroses/telar/issues/474)) ([71fe72d](https://github.com/aitoroses/telar/commit/71fe72de069f76b76c978ca53f31403de600403b))

## [4.0.0](https://github.com/aitoroses/telar/compare/v3.4.0...v4.0.0) (2026-12-09)


### ⚠ BREAKING CHANGES

* **cli:** telar cases verb and telar-view table/tree renderer; delete table.rs and std cases ([#462](https://github.com/aitoroses/telar/issues/462))

### Features

* **cli:** telar cases verb and telar-view table/tree renderer; delete table.rs and std cases ([#462](https://github.com/aitoroses/telar/issues/462)) ([4923db0](https://github.com/aitoroses/telar/commit/4923db0d77e8e24fd1c6c4852f56bd6153da2b61))

## [3.4.0](https://github.com/aitoroses/telar/compare/v3.3.0...v3.4.0) (2026-12-09)


### Features

* **core:** meet boundReached when marked or bound-blocked with answer-matched any() guard ([#471](https://github.com/aitoroses/telar/issues/471)) ([9e492c9](https://github.com/aitoroses/telar/commit/9e492c9e56e3f1f0124fe50fc536492ae4cdfe2d))

## [3.3.0](https://github.com/aitoroses/telar/compare/v3.2.0...v3.3.0) (2026-12-08)


### Features

* **cli,scenario:** adopt spec and move open cases atomically on update and host ([#465](https://github.com/aitoroses/telar/issues/465)) ([5aecf19](https://github.com/aitoroses/telar/commit/5aecf19be002d5901e90e37de9c56c1f8f25cc8c))

## [3.2.0](https://github.com/aitoroses/telar/compare/v3.1.0...v3.2.0) (2026-12-08)


### Features

* **host:** mark seats stuck after consecutive identical wake failures ([#463](https://github.com/aitoroses/telar/issues/463)) ([cfd84da](https://github.com/aitoroses/telar/commit/cfd84da699c36f8d049cc5f1484bef1f16c053e8))

## [3.1.0](https://github.com/aitoroses/telar/compare/v3.0.0...v3.1.0) (2026-12-08)


### Features

* **core,spec:** add cancel-children step effect for final transitions ([#458](https://github.com/aitoroses/telar/issues/458)) ([5b3a2bf](https://github.com/aitoroses/telar/commit/5b3a2bf12415ecf66e17d958c0fbee009684f7c6))

## [3.0.0](https://github.com/aitoroses/telar/compare/v2.0.0...v3.0.0) (2026-12-08)


### ⚠ BREAKING CHANGES

* **cli:** telar case --story, --data, cost, --fields, title match, qualified ids, seat view and pager ([#457](https://github.com/aitoroses/telar/issues/457))

### Features

* **cli:** telar case --story, --data, cost, --fields, title match, qualified ids, seat view and pager ([#457](https://github.com/aitoroses/telar/issues/457)) ([7fac657](https://github.com/aitoroses/telar/commit/7fac657b2f374647a71ce833cdea1c57b94f3b97))

## [2.0.0](https://github.com/aitoroses/telar/compare/v1.5.0...v2.0.0) (2026-12-08)


### ⚠ BREAKING CHANGES

* **cli:** refusals move from stderr to stdout, usage errors exit 2, and check --all / query --all print text on a pipe unless --json is given.

### Features

* **cli:** clap edge with per-verb help, refusals on stdout and exit codes 0/1/2 ([#449](https://github.com/aitoroses/telar/issues/449)) ([28baa09](https://github.com/aitoroses/telar/commit/28baa0916de51691fabaaebf85675523d4b66c9c))
* **cli:** telar-view, telar.case/1, telar case &lt;id&gt; and the home view ([#451](https://github.com/aitoroses/telar/issues/451)) ([1b935c5](https://github.com/aitoroses/telar/commit/1b935c57389eff2cb8f7dee0d961663f95fd53b7))
* **runner:** wake input carries the seat's open debts, and telar status shows thread rotations ([#452](https://github.com/aitoroses/telar/issues/452)) ([d850b1b](https://github.com/aitoroses/telar/commit/d850b1bf4a8c2c7d8de7a1300a815dad21dc9c86))


### Bug Fixes

* **hygiene:** exclude the generated CHANGELOG.md from typos ([#455](https://github.com/aitoroses/telar/issues/455)) ([946a027](https://github.com/aitoroses/telar/commit/946a02749b190ac26cd00bcedc1ed308a42d86c2))
* **release:** rerun a release or pin PR's CI once after a zero-job failure ([#453](https://github.com/aitoroses/telar/issues/453)) ([269ba86](https://github.com/aitoroses/telar/commit/269ba860899cb72325c9d9376635b9389be6dbcc))
* **release:** retry a release or pin PR's CI once when its newest run never started, dispatching on action_required ([#454](https://github.com/aitoroses/telar/issues/454)) ([e10481f](https://github.com/aitoroses/telar/commit/e10481f33435aa517865acf7575fb25bddb22d77))

## [1.5.0](https://github.com/aitoroses/telar/compare/v1.4.0...v1.5.0) (2026-12-07)


### Features

* **core:** work evidence can say its readings cover one turn (readingsScope) ([#446](https://github.com/aitoroses/telar/issues/446)) ([d4724a4](https://github.com/aitoroses/telar/commit/d4724a49db716da58cf8f6c74f9d1b0a673a913a))

## [1.4.0](https://github.com/aitoroses/telar/compare/v1.3.0...v1.4.0) (2026-12-07)


### Features

* **std:** a CI run that ends in startup_failure counts as a failed check after its declared restarts ([#444](https://github.com/aitoroses/telar/issues/444)) ([ee6a3d7](https://github.com/aitoroses/telar/commit/ee6a3d78d706d717a57f8381617200e105463de6))

## [1.3.0](https://github.com/aitoroses/telar/compare/v1.2.0...v1.3.0) (2026-12-07)


### Features

* **core,cli,sdk:** an open case whose data fails the adopted schema moves with a declared upcast ([#442](https://github.com/aitoroses/telar/issues/442)) ([803e9bc](https://github.com/aitoroses/telar/commit/803e9bcfed10bb680ee47d4598bc4e5de5ba00b1))

## [1.2.0](https://github.com/aitoroses/telar/compare/v1.1.1...v1.2.0) (2026-12-07)


### Features

* **core,cli:** an open case moves to the adopted spec version when the move is total ([#440](https://github.com/aitoroses/telar/issues/440)) ([9069569](https://github.com/aitoroses/telar/commit/906956901b3ef789a9cbf6512e6ffdf32b064e21))

## [1.1.1](https://github.com/aitoroses/telar/compare/v1.1.0...v1.1.1) (2026-12-07)


### Bug Fixes

* **core,cli:** a step that already ran from this state and only opens a child is no way forward ([#438](https://github.com/aitoroses/telar/issues/438)) ([7b14377](https://github.com/aitoroses/telar/commit/7b143771f048f181cd1af47f36a2e17d572909b0))

## [1.1.0](https://github.com/aitoroses/telar/compare/v1.0.2...v1.1.0) (2026-12-07)


### Features

* **host,std:** an observer can report a check as unobservable, and a case left only with such checks is reported stuck ([#435](https://github.com/aitoroses/telar/issues/435)) ([1e8c95d](https://github.com/aitoroses/telar/commit/1e8c95d42ce4681e36b985416ac32ca632188cf5))

## [1.0.2](https://github.com/aitoroses/telar/compare/v1.0.1...v1.0.2) (2026-12-07)


### Bug Fixes

* **release:** hold a release PR that changes the major for the User ([#434](https://github.com/aitoroses/telar/issues/434)) ([3d1c219](https://github.com/aitoroses/telar/commit/3d1c219ad219b0ac8075de702889438047f06cb9))

## [1.0.1](https://github.com/aitoroses/telar/compare/v1.0.0...v1.0.1) (2026-12-07)


### Bug Fixes

* **release:** one reusable release workflow merges release PRs and workflow-opened PRs with GITHUB_TOKEN ([#430](https://github.com/aitoroses/telar/issues/430)) ([cb1a851](https://github.com/aitoroses/telar/commit/cb1a851fe4070d309246477f2e8ad5b6746cbba7))

## [1.0.0](https://github.com/aitoroses/telar/compare/v0.23.3...v1.0.0) (2026-12-07)


### ⚠ BREAKING CHANGES

* **cli:** telar status prints text unless --json is given. A script that parses its output must pass --json.

### Features

* **cli:** telar status prints a text view by default ([#431](https://github.com/aitoroses/telar/issues/431)) ([75729d7](https://github.com/aitoroses/telar/commit/75729d797d1f4fe73395bfdfe2bfb416d6e7dff1))

## [0.23.3](https://github.com/aitoroses/telar/compare/v0.23.2...v0.23.3) (2026-12-07)


### Bug Fixes

* **host:** a shrink to debts already told as standing records without a Tell ([#427](https://github.com/aitoroses/telar/issues/427)) ([a72057d](https://github.com/aitoroses/telar/commit/a72057d18834092e3a82d14a896da2f53741ffab))

## [0.23.2](https://github.com/aitoroses/telar/compare/v0.23.1...v0.23.2) (2026-12-07)


### Bug Fixes

* **release:** one serialized release-PR path for push and tick ([#426](https://github.com/aitoroses/telar/issues/426)) ([a61fa88](https://github.com/aitoroses/telar/commit/a61fa8865ef580356cb6ab1a90698734c0da8da6))

## [0.23.1](https://github.com/aitoroses/telar/compare/v0.23.0...v0.23.1) (2026-12-07)


### Bug Fixes

* **core:** a child whose parent waits on it is not moved by the parent ([#423](https://github.com/aitoroses/telar/issues/423)) ([73efd0d](https://github.com/aitoroses/telar/commit/73efd0db34931d69ad8f7d2e520e31589962f52d))

## [0.23.0](https://github.com/aitoroses/telar/compare/v0.22.0...v0.23.0) (2026-12-06)


### Features

* **core:** an optional step is never listed, never waits and never wakes its seat ([#420](https://github.com/aitoroses/telar/issues/420)) ([81327e3](https://github.com/aitoroses/telar/commit/81327e3d6d1c851224ee935144a2cdc8103158ba))


### Bug Fixes

* **std:** a seat's worktree is only ever a complete worktree ([#418](https://github.com/aitoroses/telar/issues/418)) ([c978788](https://github.com/aitoroses/telar/commit/c9787889c64f34e3c0456856974d460012dd6beb))

## [0.22.0](https://github.com/aitoroses/telar/compare/v0.21.0...v0.22.0) (2026-12-06)


### Features

* **cli:** a new registration starts paused and only telar resume lets host --all run it ([#415](https://github.com/aitoroses/telar/issues/415)) ([63f164c](https://github.com/aitoroses/telar/commit/63f164cc4386138dc4ded84207aeb8552de8a911))
* **host:** a timed-out runner call names its children, and host.log lines carry UTC time ([#417](https://github.com/aitoroses/telar/issues/417)) ([5bd8129](https://github.com/aitoroses/telar/commit/5bd81292c89338012cee0cb3143702bfb5fa75de))

## [0.21.0](https://github.com/aitoroses/telar/compare/v0.20.1...v0.21.0) (2026-12-06)


### Features

* **core:** a child case's step can need one of its parent's fields ([#405](https://github.com/aitoroses/telar/issues/405)) ([5373758](https://github.com/aitoroses/telar/commit/5373758bb86b4985a7c679baba1ece04338ce082))


### Bug Fixes

* **host:** a thread lost under an active seat is not ended, so its workspace survives ([#413](https://github.com/aitoroses/telar/issues/413)) ([2a0f39b](https://github.com/aitoroses/telar/commit/2a0f39b2a8af8a165faa3ca15dab818a83ff98ae))

## [0.20.1](https://github.com/aitoroses/telar/compare/v0.20.0...v0.20.1) (2026-12-06)


### Bug Fixes

* **core:** a step whose std computed need the case data rules out is not listed ([#406](https://github.com/aitoroses/telar/issues/406)) ([def2319](https://github.com/aitoroses/telar/commit/def2319e4db18ed19f5f0565267d05760723389c))
* **host:** a thread that ends under an active seat is woken again, not stranded ([#408](https://github.com/aitoroses/telar/issues/408)) ([8fec73b](https://github.com/aitoroses/telar/commit/8fec73beca9e6595cf9eb337096511ae5449ac8f))
* **host:** observe a case under the spec it is pinned to ([#410](https://github.com/aitoroses/telar/issues/410)) ([650f0fb](https://github.com/aitoroses/telar/commit/650f0fbba5687f93cd3abd2c0d59cc74bb2284d3))

## [0.20.0](https://github.com/aitoroses/telar/compare/v0.19.0...v0.20.0) (2026-12-06)


### Features

* **host:** runner:wake carries continuing from the seat's told record ([#403](https://github.com/aitoroses/telar/issues/403)) ([8eae1e7](https://github.com/aitoroses/telar/commit/8eae1e7a1c657d73f77d21dc106b84dda9a0b3c0))


### Bug Fixes

* **std:** github-pull and github-checks page and select the merged pull the same way ([#401](https://github.com/aitoroses/telar/issues/401)) ([ed81b79](https://github.com/aitoroses/telar/commit/ed81b79c86ef5db297f46bf1aad5459c6688ccfb))


### Performance Improvements

* **cli:** use mimalloc as the global allocator ([#400](https://github.com/aitoroses/telar/issues/400)) ([2aa10a1](https://github.com/aitoroses/telar/commit/2aa10a154d7eb110334a2c02ec447102acd6c726))

## [0.19.0](https://github.com/aitoroses/telar/compare/v0.18.0...v0.19.0) (2026-12-06)


### Features

* **std:** filter github-pull and github-checks merged pulls by base branch ([#397](https://github.com/aitoroses/telar/issues/397)) ([86a2107](https://github.com/aitoroses/telar/commit/86a21070f081f5d7cc83be3c4be9018e0d67dbab))

## [0.18.0](https://github.com/aitoroses/telar/compare/v0.17.0...v0.18.0) (2026-12-06)


### Features

* **cli:** with no instance chosen, resolve the only registered one and run status, query and check as --all ([#394](https://github.com/aitoroses/telar/issues/394)) ([8d732e2](https://github.com/aitoroses/telar/commit/8d732e2b633cb1526397d15fc356db1c7f614a4d))

## [0.17.0](https://github.com/aitoroses/telar/compare/v0.16.0...v0.17.0) (2026-12-05)


### Features

* **cli:** add telar send &lt;case&gt; &lt;file&gt; to reach a role on a case ([#390](https://github.com/aitoroses/telar/issues/390)) ([318e63a](https://github.com/aitoroses/telar/commit/318e63a0791d5583b038a82c06b99cd9f57f9c2f))
* **cli:** telar upgrade &lt;version&gt;; the host re-executes its replaced binary ([#391](https://github.com/aitoroses/telar/issues/391)) ([b5c1d37](https://github.com/aitoroses/telar/commit/b5c1d375add41214c26c0f47641ddfaf8b132d13))


### Bug Fixes

* **explore:** fork only a MemoryTrailStore engine and drop the unreleased --jobs flag ([#393](https://github.com/aitoroses/telar/issues/393)) ([ecde611](https://github.com/aitoroses/telar/commit/ecde61142e7102de4dc3f1e9f345f10784d10dca))


### Performance Improvements

* **explore:** telar explore 74x faster at depth 1 and 88x at depth 2 on the guild pack, same reports ([#389](https://github.com/aitoroses/telar/issues/389)) ([0e7fd79](https://github.com/aitoroses/telar/commit/0e7fd797b2db6768f31e7ab7f0b6ee6c8142faa2))

## [0.16.0](https://github.com/aitoroses/telar/compare/v0.15.0...v0.16.0) (2026-12-05)


### Features

* **cli:** add telar retire &lt;instance&gt; ([#385](https://github.com/aitoroses/telar/issues/385)) ([9e1ef0b](https://github.com/aitoroses/telar/commit/9e1ef0b29c56759dadfdb92c2d209b3ae94842cb))
* **explore:** start from every batch of the seed and count each world once ([#387](https://github.com/aitoroses/telar/issues/387)) ([463f971](https://github.com/aitoroses/telar/commit/463f971176b5e8af3eaffbc93a09d3d1ecfa9907))
* **std:** a runner relays its seat's answers through the answer path ([#388](https://github.com/aitoroses/telar/issues/388)) ([31359e2](https://github.com/aitoroses/telar/commit/31359e2697605d2468e1697111bd302aa30771ec))
* **std:** add case-spend query for spend per case, role and seat ([#384](https://github.com/aitoroses/telar/issues/384)) ([0f9d50d](https://github.com/aitoroses/telar/commit/0f9d50d026690eaf7fef074ca47fd6ff11462949))
* **std:** read github-checks at a merged PR's merge commit with at: "merge-commit" ([#382](https://github.com/aitoroses/telar/issues/382)) ([ac178a5](https://github.com/aitoroses/telar/commit/ac178a5ec71a875622f7fc26fec192caf8d8c4c3))


### Bug Fixes

* **scenario:** explore seed carries the rules artifacts ([#381](https://github.com/aitoroses/telar/issues/381)) ([c804ee1](https://github.com/aitoroses/telar/commit/c804ee1be91d8168a7bc7e54d60714807e0d8249))

## [0.15.0](https://github.com/aitoroses/telar/compare/v0.14.0...v0.15.0) (2026-12-04)


### Features

* **std:** add opt-in failOnMergeConflict to github-checks observer ([#378](https://github.com/aitoroses/telar/issues/378)) ([f1f24ab](https://github.com/aitoroses/telar/commit/f1f24ab95d313bdc57fc33e0dbd8ac5a81c75add))

## [0.14.0](https://github.com/aitoroses/telar/compare/v0.13.0...v0.14.0) (2026-12-03)


### Features

* **core:** adopt current spec version for compatible child cases ([#374](https://github.com/aitoroses/telar/issues/374)) ([d7f92e0](https://github.com/aitoroses/telar/commit/d7f92e0557fb36d460090aa19f6b405cbdbe3755))


### Bug Fixes

* **docs:** harden docs-check.ts with CommonMark AST, underscore slugs, and retired-URL alias baseline ([#373](https://github.com/aitoroses/telar/issues/373)) ([6dca85b](https://github.com/aitoroses/telar/commit/6dca85bcbb77a34955b488d323ecdae03b17f79b))

## [0.13.0](https://github.com/aitoroses/telar/compare/v0.12.0...v0.13.0) (2026-12-03)


### Features

* **cli,std:** add actionable waiting debts, check --all, and instance-case observer ([#367](https://github.com/aitoroses/telar/issues/367)) ([50b58d2](https://github.com/aitoroses/telar/commit/50b58d2fb169991650300c3304dfe412e37be8d1))
* **docs:** add packages/telar/scripts/docs-check.ts and unit tests ([#359](https://github.com/aitoroses/telar/issues/359)) ([7d31150](https://github.com/aitoroses/telar/commit/7d311507184ec6c10b187d36c57641527421dedb))

## [0.12.0](https://github.com/aitoroses/telar/compare/v0.11.0...v0.12.0) (2026-12-03)


### Features

* **cli:** multi-instance targeting, pause/resume, status/query/host --all ([#356](https://github.com/aitoroses/telar/issues/356)) ([61ed113](https://github.com/aitoroses/telar/commit/61ed1138be695b8363cd53e089683320f495d564))

## [0.11.0](https://github.com/aitoroses/telar/compare/v0.10.0...v0.11.0) (2026-12-02)


### Features

* **host,sdk:** root-scoped powers.files bridge and host local-import watch ([#355](https://github.com/aitoroses/telar/issues/355)) ([5b55dba](https://github.com/aitoroses/telar/commit/5b55dba2201ec6c805749a1d185b92dd1cb72188))
* **std:** non-brittle github-checks matching and commandObserver roots ([#353](https://github.com/aitoroses/telar/issues/353)) ([9c00fba](https://github.com/aitoroses/telar/commit/9c00fba54abc665e3cedac8bb9fca861e10b6c89))

## [0.10.0](https://github.com/aitoroses/telar/compare/v0.9.1...v0.10.0) (2026-12-02)


### Features

* **std:** add telar.std/iso-utc/1 value validator ([#351](https://github.com/aitoroses/telar/issues/351)) ([0158974](https://github.com/aitoroses/telar/commit/01589742bdf070d53722c044c4780b61217be8a8))

## [0.9.1](https://github.com/aitoroses/telar/compare/v0.9.0...v0.9.1) (2026-12-02)


### Bug Fixes

* **std:** support after floor and strict pagination guard in github-checks ([#349](https://github.com/aitoroses/telar/issues/349)) ([5eb74f4](https://github.com/aitoroses/telar/commit/5eb74f477da20f5bc0c22b2a4f1779a9edd230dc))

## [0.9.0](https://github.com/aitoroses/telar/compare/v0.8.3...v0.9.0) (2026-12-02)


### Features

* **core,std:** support NeedSpec::Check expect and latest GitHub check-runs ([#347](https://github.com/aitoroses/telar/issues/347)) ([6fa9ec3](https://github.com/aitoroses/telar/commit/6fa9ec3a5341285034438b1b5734bb22e4c70f3f))

## [0.8.3](https://github.com/aitoroses/telar/compare/v0.8.2...v0.8.3) (2026-12-02)


### Bug Fixes

* **core-formal:** retarget 4 stale formal mutation patches ([#342](https://github.com/aitoroses/telar/issues/342)) ([ea09e13](https://github.com/aitoroses/telar/commit/ea09e137d05da02484ddf9b71900d9af02bb85e7))
* **telar:** honor cargo target_directory in TS tests and verify script ([#336](https://github.com/aitoroses/telar/issues/336)) ([2c8a864](https://github.com/aitoroses/telar/commit/2c8a86402b7d20956a9603e157246e892f8a5405))

## [0.8.2](https://github.com/aitoroses/telar/compare/v0.8.1...v0.8.2) (2026-12-02)


### Bug Fixes

* **core,cli,std:** evaluate std computed checks in anyOf, poll before settling seats, allow judgment extraData ([#332](https://github.com/aitoroses/telar/issues/332)) ([90cc3c5](https://github.com/aitoroses/telar/commit/90cc3c59ffdaeebfb3ab742bce7e2ba1d40d4b01))

## [0.8.1](https://github.com/aitoroses/telar/compare/v0.8.0...v0.8.1) (2026-12-01)


### Bug Fixes

* **host:** keep field and all seats alive across empty case gaps ([098787a](https://github.com/aitoroses/telar/commit/098787a69203395118e43123677ad55b9af3719c))
* **host:** keep field and all seats alive across empty case gaps ([0a403a0](https://github.com/aitoroses/telar/commit/0a403a06579c7745256269d0d65f51546b2e0140))
* **host:** require prior standing_only and strict shrink in nudge ([9e341fe](https://github.com/aitoroses/telar/commit/9e341fedbc9df96a5646a5c5b79781bb564ff5f4))
* **host:** standby boot prompt and standing shrink self-echo suppression ([9ab3356](https://github.com/aitoroses/telar/commit/9ab3356595aa12628ea57efe52d6d2883b0841c8))
* **host:** use standby prompt on boot and suppress standing shrink self-echo ([32da4e9](https://github.com/aitoroses/telar/commit/32da4e9378a56f6ef14601438b0adc848d694c53))

## [0.8.0](https://github.com/aitoroses/telar/compare/v0.7.0...v0.8.0) (2026-12-01)


### Features

* **cli,core:** auto-adopt config in host, report liveness, remove telar adopt ([d3b8812](https://github.com/aitoroses/telar/commit/d3b88124e20667d6e2be1671bd1181ff80a8233c))
* **cli,core:** auto-adopt config in host, report liveness, remove telar adopt ([e8794a1](https://github.com/aitoroses/telar/commit/e8794a1913d2d34b2f2d0ea0c33978a2fedab24c))


### Bug Fixes

* **cli,sdk:** require saved route for displaced live refs and document idempotent end ([13e5e99](https://github.com/aitoroses/telar/commit/13e5e99ce5c71c81b68aefb08a295d5097b8b3f5))
* **cli:** preserve displaced runner cleanup routes and commit per seat ([399f844](https://github.com/aitoroses/telar/commit/399f8443591bf9b085bb6180cb235c0fbec19a4c))
* **core,cli:** replay legacy adoption facts, end displaced seats, scope binding check ([38a2709](https://github.com/aitoroses/telar/commit/38a2709e5f83d073dca22366fa385627f2bef8f0))

## [0.7.0](https://github.com/aitoroses/telar/compare/v0.6.0...v0.7.0) (2026-12-01)


### Features

* **std,core:** clean empty seat workspace dirs, report string length, deduplicate show brief ([81c8a20](https://github.com/aitoroses/telar/commit/81c8a2049c67d2afbd5b01f6095d9e76ddc88bef))
* **std,core:** clean empty seat workspace dirs, report string length, deduplicate show brief ([af1d60c](https://github.com/aitoroses/telar/commit/af1d60c493f11756740d6af2f249b1a9ef22c98b))


### Bug Fixes

* **cli,host:** persist bound-reached, standing states, deduplicate wake prompt ([c5f1d2b](https://github.com/aitoroses/telar/commit/c5f1d2b032da8f9327c88e318ba8f8cba3134e94))
* **cli,host:** persist bound-reached, standing states, deduplicate wake prompt ([9e78770](https://github.com/aitoroses/telar/commit/9e787706569221f4b5c604a7dcfe791cc82b6195))
* **host:** include standing_only in SeatWork digest ([4cc7cec](https://github.com/aitoroses/telar/commit/4cc7cecf9bad2edc8cdf23167fc5b2fb2236008e))

## [0.6.0](https://github.com/aitoroses/telar/compare/v0.5.0...v0.6.0) (2026-12-01)


### Features

* **js:** QuickJS memory limit 64 MiB ([652745a](https://github.com/aitoroses/telar/commit/652745af5c9c11d8f10ca13cc70a89212a1db7a7))
* **js:** raise QuickJS memory limit to 64 MiB ([8d57487](https://github.com/aitoroses/telar/commit/8d5748717ce2db60dc0cb9561130376bcc3f3f13))

## [0.5.0](https://github.com/aitoroses/telar/compare/v0.4.0...v0.5.0) (2026-12-01)


### Features

* **test:** stream scenarios one at a time ([920367f](https://github.com/aitoroses/telar/commit/920367f9dcbed90f37e81bebe07c0c39ff732358))
* **test:** stream scenarios one at a time ([7e7247e](https://github.com/aitoroses/telar/commit/7e7247e2bcc561147d2ed3d266836379d9f1d39e))

## [0.4.0](https://github.com/aitoroses/telar/compare/v0.3.0...v0.4.0) (2026-12-01)


### Features

* **std:** add githubPullObserver for github.merged ([266804f](https://github.com/aitoroses/telar/commit/266804f451a47ace9a6cb444ddc587caadd4194f))
* **std:** github.merged observer ([8512476](https://github.com/aitoroses/telar/commit/85124768da537dfc7cb2ff5fd2cdcb646cb38c1a))


### Bug Fixes

* **std:** match short head sha in githubPullObserver ([a28d149](https://github.com/aitoroses/telar/commit/a28d1498e0b132f79df01beec14240e6eecb8ffa))

## [0.3.0](https://github.com/aitoroses/telar/compare/v0.2.0...v0.3.0) (2026-12-01)


### Features

* **host:** read.rules() and a read view at seat end ([e2b69e7](https://github.com/aitoroses/telar/commit/e2b69e71e082d5f9aa25874fbe28367bf17afb80))
* **host:** read.rules() and a read view at seat end ([7274097](https://github.com/aitoroses/telar/commit/7274097c6cb89b1c3fe49e747fe3f64b50d80339))

## [0.2.0](https://github.com/aitoroses/telar/compare/v0.1.0...v0.2.0) (2026-12-01)


### Features

* **build:** telar-module stamps its SDK, and telar build refuses a module without the binary's stamp ([0878e48](https://github.com/aitoroses/telar/commit/0878e48906917eac26e6182a0c6fe197ff09cbe5))
* **cli:** bind manual seats on host and resolve manual seats without TELAR_SEAT ([5b900a4](https://github.com/aitoroses/telar/commit/5b900a49d0d8bd7ed53a87b8113f66f0a1ec5d16))
* **cli:** refuse unseated owing roles in check and unadopted specs in host ([45c8ce6](https://github.com/aitoroses/telar/commit/45c8ce609bd33462ea82cc61cb208270261329b0))
* **cli:** refuse unseated owing roles in check and unadopted specs in host ([11ca166](https://github.com/aitoroses/telar/commit/11ca16614c39485b1d9e5dc3e2951c7d9816d1a8))
* **core,sdk,docs:** enforce WorkEvidence and drop durationMs from readings (W60 PR 1) ([869a27e](https://github.com/aitoroses/telar/commit/869a27e9cf3ecb1a4910f1fca96c2969b1217596))
* **core,sdk:** unify world Evidence with canonical UTC at (W60 PR 1) ([fd46304](https://github.com/aitoroses/telar/commit/fd4630436c5b5a753887c3e037a6f889a2e33234))
* **core:** a missed-ack case opens as a child of its message's case ([6b8a0fb](https://github.com/aitoroses/telar/commit/6b8a0fb432ff0e8ed7beaea23f59342cca8c0b2d))
* **core:** a step can wait until listed cases end (casesEnded) ([8b965b5](https://github.com/aitoroses/telar/commit/8b965b5bf6b438cd65b6ebca68a3fb4e57c63f01))
* **core:** live rules sit outside the version and are adopted as rules-adopted ([d7c98d5](https://github.com/aitoroses/telar/commit/d7c98d595dd0af862700dc4ab37484697d57fa1a))
* **host:** runner end gets its seat, and one seat's runner error no longer stops the pass ([30b6f5c](https://github.com/aitoroses/telar/commit/30b6f5c12fd08f0c318b8488dc28c45a194adad7))
* **network:** standard GitHub auth, env:NAME secretRef, per-entry bearer binding ([312bcaa](https://github.com/aitoroses/telar/commit/312bcaa3fc83c8a5932f488fc35a302addcb92fc))
* **network:** standard GitHub auth, env:NAME secretRef, per-entry bearer binding ([77fec86](https://github.com/aitoroses/telar/commit/77fec86d903586dd009a621931606b6e851524c6))
* **seat:** a runner declares an identity and a command finds its seat by it ([1a0a78b](https://github.com/aitoroses/telar/commit/1a0a78b08af8f1fdd8d910ca384c9bb31c849089))
* **seat:** the engine and the host bind a seat by the role's roster binding ([8f6a785](https://github.com/aitoroses/telar/commit/8f6a785d6804f153f60696783eb1b95bda7b95a0))


### Bug Fixes

* **cli:** the seat identity resolves through the instance Context resolves ([9f18d31](https://github.com/aitoroses/telar/commit/9f18d31817d230e6fc445cbbce820c9489dfad2e))
* **core,std,sdk:** type Rust WorkEvidence and refuse readings.durationMs on all new writes (W60 PR 1) ([f4c9327](https://github.com/aitoroses/telar/commit/f4c93279de8543b77864979d79e3dbc4d4724e23))
* **network:** GitHub token goes only to the GitHub pieces ([e45681d](https://github.com/aitoroses/telar/commit/e45681dc2b27edc07766d7f58a18163160d32c35))
* **release:** accept only a release tag in the verify jobs too ([b8acf76](https://github.com/aitoroses/telar/commit/b8acf761b925ed85354146fed13df72142393893))
* **release:** accept only a release tag, and pin the SDK attestation to the tag's commit ([da74fb7](https://github.com/aitoroses/telar/commit/da74fb74cccdb1216a094f22eac8726066aa9c90))
* **release:** publish the attested SDK asset by ./ path, dispatch a tag to republish, verify binaries apart from npm ([ad89507](https://github.com/aitoroses/telar/commit/ad895076e094647b2d0c407ad860efad29d31d50))
* **release:** publish the release's attested SDK asset once, and verify the binaries apart from npm ([c92652c](https://github.com/aitoroses/telar/commit/c92652c16b1a624a096e5cf63e9b5b013b05e27b))
* **release:** publish the SDK tarball by ./ path, and let a dispatch with a tag publish an existing release's attested SDK ([eabee38](https://github.com/aitoroses/telar/commit/eabee3894b8532388d0e26b33f9c151bb68dbe42))
* **score:** build score's module in check.sh and stop committing it and its lock, so a version bump needs no hand edit ([6a67d4b](https://github.com/aitoroses/telar/commit/6a67d4b566cd627f3d1f37ab61d3eecb097abe1f))
* **scripts:** explore-lock claims slots with an exclusive create; its test runs on fifo barriers ([ff0c23f](https://github.com/aitoroses/telar/commit/ff0c23f6bcab4cf7f7c9a90c6f7f9e2626283395))


### Performance Improvements

* **core:** replay grows linearly in cases ([a9af920](https://github.com/aitoroses/telar/commit/a9af92029bbff4b5b62b3326fab0169dbfd21f6a))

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
