# Changelog

## [0.1.0](https://github.com/aitoroses/telar/compare/v0.23.1...v0.1.0) (2026-12-07)


### Features

* **build:** telar build refuses unless node_modules/telar is @aitoroses/telar at the binary's version ([a80a292](https://github.com/aitoroses/telar/commit/a80a292e41b7e088f762f08ccfd7eb887e6c11ec))
* **build:** telar-module stamps its SDK and telar build refuses a module without the binary's stamp ([1935126](https://github.com/aitoroses/telar/commit/19351262b4d9aadb0765b3c9ddcc1a6c7601751d))
* **build:** telar-module stamps its SDK, and telar build refuses a module without the binary's stamp ([0878e48](https://github.com/aitoroses/telar/commit/0878e48906917eac26e6182a0c6fe197ff09cbe5))
* **cli,core:** auto-adopt config in host, report liveness, remove telar adopt ([d3b8812](https://github.com/aitoroses/telar/commit/d3b88124e20667d6e2be1671bd1181ff80a8233c))
* **cli,core:** auto-adopt config in host, report liveness, remove telar adopt ([e8794a1](https://github.com/aitoroses/telar/commit/e8794a1913d2d34b2f2d0ea0c33978a2fedab24c))
* **cli,std:** add actionable waiting debts, check --all, and instance-case observer ([#367](https://github.com/aitoroses/telar/issues/367)) ([50b58d2](https://github.com/aitoroses/telar/commit/50b58d2fb169991650300c3304dfe412e37be8d1))
* **cli:** a new registration starts paused and only telar resume lets host --all run it ([#415](https://github.com/aitoroses/telar/issues/415)) ([63f164c](https://github.com/aitoroses/telar/commit/63f164cc4386138dc4ded84207aeb8552de8a911))
* **cli:** add telar retire &lt;instance&gt; ([#385](https://github.com/aitoroses/telar/issues/385)) ([9e1ef0b](https://github.com/aitoroses/telar/commit/9e1ef0b29c56759dadfdb92c2d209b3ae94842cb))
* **cli:** add telar send &lt;case&gt; &lt;file&gt; to reach a role on a case ([#390](https://github.com/aitoroses/telar/issues/390)) ([318e63a](https://github.com/aitoroses/telar/commit/318e63a0791d5583b038a82c06b99cd9f57f9c2f))
* **cli:** bind manual seats on host and resolve manual seats without TELAR_SEAT ([5b900a4](https://github.com/aitoroses/telar/commit/5b900a49d0d8bd7ed53a87b8113f66f0a1ec5d16))
* **cli:** multi-instance targeting, pause/resume, status/query/host --all ([#356](https://github.com/aitoroses/telar/issues/356)) ([61ed113](https://github.com/aitoroses/telar/commit/61ed1138be695b8363cd53e089683320f495d564))
* **cli:** refuse unseated owing roles in check and unadopted specs in host ([45c8ce6](https://github.com/aitoroses/telar/commit/45c8ce609bd33462ea82cc61cb208270261329b0))
* **cli:** refuse unseated owing roles in check and unadopted specs in host ([11ca166](https://github.com/aitoroses/telar/commit/11ca16614c39485b1d9e5dc3e2951c7d9816d1a8))
* **cli:** resolve the instance from any directory; add telar use and telar context ([4fcd989](https://github.com/aitoroses/telar/commit/4fcd98990141101e2cd9e61c75cba695dbd83d1d))
* **cli:** telar status is the host view, telar query runs queries, and the host holds host.lock ([5696930](https://github.com/aitoroses/telar/commit/5696930609b6892888aec155c1e4a82660d8a134))
* **cli:** telar update writes the lock and telar check only verifies it ([7fd5b97](https://github.com/aitoroses/telar/commit/7fd5b97aa940a919e0d94a95b9d731386a65d5a1))
* **cli:** telar upgrade &lt;version&gt;; the host re-executes its replaced binary ([#391](https://github.com/aitoroses/telar/issues/391)) ([b5c1d37](https://github.com/aitoroses/telar/commit/b5c1d375add41214c26c0f47641ddfaf8b132d13))
* **cli:** with no instance chosen, resolve the only registered one and run status, query and check as --all ([#394](https://github.com/aitoroses/telar/issues/394)) ([8d732e2](https://github.com/aitoroses/telar/commit/8d732e2b633cb1526397d15fc356db1c7f614a4d))
* **core,sdk,docs:** enforce WorkEvidence and drop durationMs from readings (W60 PR 1) ([869a27e](https://github.com/aitoroses/telar/commit/869a27e9cf3ecb1a4910f1fca96c2969b1217596))
* **core,sdk:** unify world Evidence with canonical UTC at (W60 PR 1) ([fd46304](https://github.com/aitoroses/telar/commit/fd4630436c5b5a753887c3e037a6f889a2e33234))
* **core,sdk:** unify world Evidence with canonical UTC at (W60 PR 1) ([aa95e0d](https://github.com/aitoroses/telar/commit/aa95e0d905ec9be71d526a56eddeef4681df7dca))
* **core,std:** support NeedSpec::Check expect and latest GitHub check-runs ([#347](https://github.com/aitoroses/telar/issues/347)) ([6fa9ec3](https://github.com/aitoroses/telar/commit/6fa9ec3a5341285034438b1b5734bb22e4c70f3f))
* **core:** a child case's step can need one of its parent's fields ([#405](https://github.com/aitoroses/telar/issues/405)) ([5373758](https://github.com/aitoroses/telar/commit/5373758bb86b4985a7c679baba1ece04338ce082))
* **core:** a missed-ack case opens as a child of its message's case ([6b8a0fb](https://github.com/aitoroses/telar/commit/6b8a0fb432ff0e8ed7beaea23f59342cca8c0b2d))
* **core:** a source key opens one case, and replay refuses a second ([f39ca63](https://github.com/aitoroses/telar/commit/f39ca6337113022b990651ae0680a8755bfc63fa))
* **core:** a step can wait until listed cases end (casesEnded) ([8b965b5](https://github.com/aitoroses/telar/commit/8b965b5bf6b438cd65b6ebca68a3fb4e57c63f01))
* **core:** adopt current spec version for compatible child cases ([#374](https://github.com/aitoroses/telar/issues/374)) ([d7f92e0](https://github.com/aitoroses/telar/commit/d7f92e0557fb36d460090aa19f6b405cbdbe3755))
* **core:** an optional step is never listed, never waits and never wakes its seat ([#420](https://github.com/aitoroses/telar/issues/420)) ([81327e3](https://github.com/aitoroses/telar/commit/81327e3d6d1c851224ee935144a2cdc8103158ba))
* **core:** live rules sit outside the version and are adopted as rules-adopted ([d7c98d5](https://github.com/aitoroses/telar/commit/d7c98d595dd0af862700dc4ab37484697d57fa1a))
* **docs:** add packages/telar/scripts/docs-check.ts and unit tests ([#359](https://github.com/aitoroses/telar/issues/359)) ([7d31150](https://github.com/aitoroses/telar/commit/7d311507184ec6c10b187d36c57641527421dedb))
* **explore:** start from every batch of the seed and count each world once ([#387](https://github.com/aitoroses/telar/issues/387)) ([463f971](https://github.com/aitoroses/telar/commit/463f971176b5e8af3eaffbc93a09d3d1ecfa9907))
* **grants:** a piece's cwd may be inside its granted state roots ([f629fe9](https://github.com/aitoroses/telar/commit/f629fe9d2ec2a82bd4bf958a3b2725c66dc8f701))
* **grants:** granted roots under state/&lt;inst&gt;/roots/ on the rebuilt [#255](https://github.com/aitoroses/telar/issues/255) ([ad17f10](https://github.com/aitoroses/telar/commit/ad17f1072164b8e0c84b1d715256aa62aab0fb36))
* **host,sdk:** root-scoped powers.files bridge and host local-import watch ([#355](https://github.com/aitoroses/telar/issues/355)) ([5b55dba](https://github.com/aitoroses/telar/commit/5b55dba2201ec6c805749a1d185b92dd1cb72188))
* **host:** a timed-out runner call names its children, and host.log lines carry UTC time ([#417](https://github.com/aitoroses/telar/issues/417)) ([5bd8129](https://github.com/aitoroses/telar/commit/5bd81292c89338012cee0cb3143702bfb5fa75de))
* **host:** read.rules() and a read view at seat end ([e2b69e7](https://github.com/aitoroses/telar/commit/e2b69e71e082d5f9aa25874fbe28367bf17afb80))
* **host:** read.rules() and a read view at seat end ([7274097](https://github.com/aitoroses/telar/commit/7274097c6cb89b1c3fe49e747fe3f64b50d80339))
* **host:** runner end gets its seat, and one seat's runner error no longer stops the pass ([30b6f5c](https://github.com/aitoroses/telar/commit/30b6f5c12fd08f0c318b8488dc28c45a194adad7))
* **host:** runner:wake carries continuing from the seat's told record ([#403](https://github.com/aitoroses/telar/issues/403)) ([8eae1e7](https://github.com/aitoroses/telar/commit/8eae1e7a1c657d73f77d21dc106b84dda9a0b3c0))
* **host:** the runner ref lives on the trail, so state/ is regenerable (W71 item 5) ([76e6a33](https://github.com/aitoroses/telar/commit/76e6a332288bdabe53fbbf5937447739d45a6a77))
* **js:** QuickJS memory limit 64 MiB ([652745a](https://github.com/aitoroses/telar/commit/652745af5c9c11d8f10ca13cc70a89212a1db7a7))
* **js:** raise QuickJS memory limit to 64 MiB ([8d57487](https://github.com/aitoroses/telar/commit/8d5748717ce2db60dc0cb9561130376bcc3f3f13))
* **js:** read.query runs a declared query on the reader's view ([c9903f3](https://github.com/aitoroses/telar/commit/c9903f3fecabdd3ada4c10aa619265393265fdda))
* **js:** read.query runs a declared query on the reader's view ([06e596a](https://github.com/aitoroses/telar/commit/06e596a984b7a5687b140793171c85c053f5e7e5))
* **network:** standard GitHub auth, env:NAME secretRef, per-entry bearer binding ([312bcaa](https://github.com/aitoroses/telar/commit/312bcaa3fc83c8a5932f488fc35a302addcb92fc))
* **network:** standard GitHub auth, env:NAME secretRef, per-entry bearer binding ([77fec86](https://github.com/aitoroses/telar/commit/77fec86d903586dd009a621931606b6e851524c6))
* **release:** one release workflow: 0.1.0, install.sh, npm by trusted publishing, verify ([a802adf](https://github.com/aitoroses/telar/commit/a802adf1a84f19a2a648de3c3846880244f57076))
* **release:** the npm package is @aitoroses/telar, installed under the name telar ([56b7e68](https://github.com/aitoroses/telar/commit/56b7e68b2d931e7e4ef8b7ba418c3121fb7dcb7b))
* **scenario:** a scenario polls a source with a step ([af97019](https://github.com/aitoroses/telar/commit/af970194e10407bbbf87d9b23e0ebe5cd50697f5))
* **scenario:** world.process runs the installation's observers under stubbed processes ([4d43268](https://github.com/aitoroses/telar/commit/4d43268700ea4b82da74001f225e106decaa49c6))
* **scenario:** world.process runs the installation's observers under stubbed processes ([52b6059](https://github.com/aitoroses/telar/commit/52b60595c10508ea180264a959b2e21194340b7d))
* **seat:** a runner declares an identity and a command finds its seat by it ([1a0a78b](https://github.com/aitoroses/telar/commit/1a0a78b08af8f1fdd8d910ca384c9bb31c849089))
* **seat:** the engine and the host bind a seat by the role's roster binding ([8f6a785](https://github.com/aitoroses/telar/commit/8f6a785d6804f153f60696783eb1b95bda7b95a0))
* **show:** a waiting case names the cases it waits on ([b889e2a](https://github.com/aitoroses/telar/commit/b889e2ab52b07201929e0c83f7629e19540baa75))
* **std,core:** clean empty seat workspace dirs, report string length, deduplicate show brief ([81c8a20](https://github.com/aitoroses/telar/commit/81c8a2049c67d2afbd5b01f6095d9e76ddc88bef))
* **std,core:** clean empty seat workspace dirs, report string length, deduplicate show brief ([af1d60c](https://github.com/aitoroses/telar/commit/af1d60c493f11756740d6af2f249b1a9ef22c98b))
* **std:** a runner relays its seat's answers through the answer path ([#388](https://github.com/aitoroses/telar/issues/388)) ([31359e2](https://github.com/aitoroses/telar/commit/31359e2697605d2468e1697111bd302aa30771ec))
* **std:** add case-spend query for spend per case, role and seat ([#384](https://github.com/aitoroses/telar/issues/384)) ([0f9d50d](https://github.com/aitoroses/telar/commit/0f9d50d026690eaf7fef074ca47fd6ff11462949))
* **std:** add githubPullObserver for github.merged ([266804f](https://github.com/aitoroses/telar/commit/266804f451a47ace9a6cb444ddc587caadd4194f))
* **std:** add opt-in failOnMergeConflict to github-checks observer ([#378](https://github.com/aitoroses/telar/issues/378)) ([f1f24ab](https://github.com/aitoroses/telar/commit/f1f24ab95d313bdc57fc33e0dbd8ac5a81c75add))
* **std:** add telar.std/iso-utc/1 value validator ([#351](https://github.com/aitoroses/telar/issues/351)) ([0158974](https://github.com/aitoroses/telar/commit/01589742bdf070d53722c044c4780b61217be8a8))
* **std:** filter github-pull and github-checks merged pulls by base branch ([#397](https://github.com/aitoroses/telar/issues/397)) ([86a2107](https://github.com/aitoroses/telar/commit/86a21070f081f5d7cc83be3c4be9018e0d67dbab))
* **std:** github.merged observer ([8512476](https://github.com/aitoroses/telar/commit/85124768da537dfc7cb2ff5fd2cdcb646cb38c1a))
* **std:** non-brittle github-checks matching and commandObserver roots ([#353](https://github.com/aitoroses/telar/issues/353)) ([9c00fba](https://github.com/aitoroses/telar/commit/9c00fba54abc665e3cedac8bb9fca861e10b6c89))
* **std:** read github-checks at a merged PR's merge commit with at: "merge-commit" ([#382](https://github.com/aitoroses/telar/issues/382)) ([ac178a5](https://github.com/aitoroses/telar/commit/ac178a5ec71a875622f7fc26fec192caf8d8c4c3))
* **test:** stream scenarios one at a time ([920367f](https://github.com/aitoroses/telar/commit/920367f9dcbed90f37e81bebe07c0c39ff732358))
* **test:** stream scenarios one at a time ([7e7247e](https://github.com/aitoroses/telar/commit/7e7247e2bcc561147d2ed3d266836379d9f1d39e))


### Bug Fixes

* **cli,host:** persist bound-reached, standing states, deduplicate wake prompt ([c5f1d2b](https://github.com/aitoroses/telar/commit/c5f1d2b032da8f9327c88e318ba8f8cba3134e94))
* **cli,host:** persist bound-reached, standing states, deduplicate wake prompt ([9e78770](https://github.com/aitoroses/telar/commit/9e787706569221f4b5c604a7dcfe791cc82b6195))
* **cli,sdk:** require saved route for displaced live refs and document idempotent end ([13e5e99](https://github.com/aitoroses/telar/commit/13e5e99ce5c71c81b68aefb08a295d5097b8b3f5))
* **cli:** preserve displaced runner cleanup routes and commit per seat ([399f844](https://github.com/aitoroses/telar/commit/399f8443591bf9b085bb6180cb235c0fbec19a4c))
* **cli:** the seat identity resolves through the instance Context resolves ([9f18d31](https://github.com/aitoroses/telar/commit/9f18d31817d230e6fc445cbbce820c9489dfad2e))
* **core-formal:** retarget 4 stale formal mutation patches ([#342](https://github.com/aitoroses/telar/issues/342)) ([ea09e13](https://github.com/aitoroses/telar/commit/ea09e137d05da02484ddf9b71900d9af02bb85e7))
* **core,cli,std:** evaluate std computed checks in anyOf, poll before settling seats, allow judgment extraData ([#332](https://github.com/aitoroses/telar/issues/332)) ([90cc3c5](https://github.com/aitoroses/telar/commit/90cc3c59ffdaeebfb3ab742bce7e2ba1d40d4b01))
* **core,cli:** replay legacy adoption facts, end displaced seats, scope binding check ([38a2709](https://github.com/aitoroses/telar/commit/38a2709e5f83d073dca22366fa385627f2bef8f0))
* **core,std,sdk:** type Rust WorkEvidence and refuse readings.durationMs on all new writes (W60 PR 1) ([f4c9327](https://github.com/aitoroses/telar/commit/f4c93279de8543b77864979d79e3dbc4d4724e23))
* **core:** a child whose parent waits on it is not moved by the parent ([#423](https://github.com/aitoroses/telar/issues/423)) ([73efd0d](https://github.com/aitoroses/telar/commit/73efd0db34931d69ad8f7d2e520e31589962f52d))
* **core:** a step whose std computed need the case data rules out is not listed ([#406](https://github.com/aitoroses/telar/issues/406)) ([def2319](https://github.com/aitoroses/telar/commit/def2319e4db18ed19f5f0565267d05760723389c))
* **docs:** harden docs-check.ts with CommonMark AST, underscore slugs, and retired-URL alias baseline ([#373](https://github.com/aitoroses/telar/issues/373)) ([6dca85b](https://github.com/aitoroses/telar/commit/6dca85bcbb77a34955b488d323ecdae03b17f79b))
* **explore:** fork only a MemoryTrailStore engine and drop the unreleased --jobs flag ([#393](https://github.com/aitoroses/telar/issues/393)) ([ecde611](https://github.com/aitoroses/telar/commit/ecde61142e7102de4dc3f1e9f345f10784d10dca))
* **host:** a thread lost under an active seat is not ended, so its workspace survives ([#413](https://github.com/aitoroses/telar/issues/413)) ([2a0f39b](https://github.com/aitoroses/telar/commit/2a0f39b2a8af8a165faa3ca15dab818a83ff98ae))
* **host:** a thread that ends under an active seat is woken again, not stranded ([#408](https://github.com/aitoroses/telar/issues/408)) ([8fec73b](https://github.com/aitoroses/telar/commit/8fec73beca9e6595cf9eb337096511ae5449ac8f))
* **host:** include standing_only in SeatWork digest ([4cc7cec](https://github.com/aitoroses/telar/commit/4cc7cecf9bad2edc8cdf23167fc5b2fb2236008e))
* **host:** keep field and all seats alive across empty case gaps ([098787a](https://github.com/aitoroses/telar/commit/098787a69203395118e43123677ad55b9af3719c))
* **host:** keep field and all seats alive across empty case gaps ([0a403a0](https://github.com/aitoroses/telar/commit/0a403a06579c7745256269d0d65f51546b2e0140))
* **host:** observe a case under the spec it is pinned to ([#410](https://github.com/aitoroses/telar/issues/410)) ([650f0fb](https://github.com/aitoroses/telar/commit/650f0fbba5687f93cd3abd2c0d59cc74bb2284d3))
* **host:** require prior standing_only and strict shrink in nudge ([9e341fe](https://github.com/aitoroses/telar/commit/9e341fedbc9df96a5646a5c5b79781bb564ff5f4))
* **host:** standby boot prompt and standing shrink self-echo suppression ([9ab3356](https://github.com/aitoroses/telar/commit/9ab3356595aa12628ea57efe52d6d2883b0841c8))
* **host:** use standby prompt on boot and suppress standing shrink self-echo ([32da4e9](https://github.com/aitoroses/telar/commit/32da4e9378a56f6ef14601438b0adc848d694c53))
* **just:** explore-lock self-test warns instead of failing on Linux ([399b531](https://github.com/aitoroses/telar/commit/399b5318446d0861ae220f8cc70f8e1347e80ea6))
* **just:** explore-lock self-test warns instead of failing on Linux ([04f831a](https://github.com/aitoroses/telar/commit/04f831ae1983b7b5b43be784d604c4db8706f0b9))
* **just:** the lock self-test fails on every OS again ([d4e8416](https://github.com/aitoroses/telar/commit/d4e8416e6bbc6773177e7b42fc87370f942299f7))
* **network:** GitHub token goes only to the GitHub pieces ([e45681d](https://github.com/aitoroses/telar/commit/e45681dc2b27edc07766d7f58a18163160d32c35))
* **read:** read.query reads the call's snapshot, with no newer facts ([d5a90b0](https://github.com/aitoroses/telar/commit/d5a90b00539af40dc445ba03deefab5d25163afd))
* **release:** accept only a release tag in the verify jobs too ([b8acf76](https://github.com/aitoroses/telar/commit/b8acf761b925ed85354146fed13df72142393893))
* **release:** accept only a release tag, and pin the SDK attestation to the tag's commit ([da74fb7](https://github.com/aitoroses/telar/commit/da74fb74cccdb1216a094f22eac8726066aa9c90))
* **release:** publish the attested SDK asset by ./ path, dispatch a tag to republish, verify binaries apart from npm ([ad89507](https://github.com/aitoroses/telar/commit/ad895076e094647b2d0c407ad860efad29d31d50))
* **release:** publish the release's attested SDK asset once, and verify the binaries apart from npm ([c92652c](https://github.com/aitoroses/telar/commit/c92652c16b1a624a096e5cf63e9b5b013b05e27b))
* **release:** publish the SDK tarball by ./ path, and let a dispatch with a tag publish an existing release's attested SDK ([eabee38](https://github.com/aitoroses/telar/commit/eabee3894b8532388d0e26b33f9c151bb68dbe42))
* **scenario:** explore seed carries the rules artifacts ([#381](https://github.com/aitoroses/telar/issues/381)) ([c804ee1](https://github.com/aitoroses/telar/commit/c804ee1be91d8168a7bc7e54d60714807e0d8249))
* **score:** build score's module in check.sh and stop committing it and its lock, so a version bump needs no hand edit ([6a67d4b](https://github.com/aitoroses/telar/commit/6a67d4b566cd627f3d1f37ab61d3eecb097abe1f))
* **scripts:** every blocking read in the lock test times out ([6e8ecbb](https://github.com/aitoroses/telar/commit/6e8ecbbd29c503655a16df14bd50972165e9387f))
* **scripts:** explore-lock claims a slot with an exclusive file create ([6fded79](https://github.com/aitoroses/telar/commit/6fded799cb630ece940397f37978384e13f7e187))
* **scripts:** explore-lock claims slots with an exclusive create; its test runs on fifo barriers ([ff0c23f](https://github.com/aitoroses/telar/commit/ff0c23f6bcab4cf7f7c9a90c6f7f9e2626283395))
* **scripts:** lock test reads holder readiness from its own channel ([87b77e6](https://github.com/aitoroses/telar/commit/87b77e6e1b6c97b3ab2b8f93ec901a998fe23438))
* **scripts:** lock test seeds slots with the lock's claim and reads wait lines until both slots show ([05388f2](https://github.com/aitoroses/telar/commit/05388f266a767ad04bd2f37b06d74994370839e8))
* **scripts:** lock test stops a holder's lock process on failure ([5d589b8](https://github.com/aitoroses/telar/commit/5d589b84efa6116f12afb6d41bfa1c109ad15e01))
* **show:** a hidden listed case stays in awaits until the step is taken ([8fc5845](https://github.com/aitoroses/telar/commit/8fc584525100d851dfa451371a3efb70afa437e8))
* **std:** a seat's worktree is only ever a complete worktree ([#418](https://github.com/aitoroses/telar/issues/418)) ([c978788](https://github.com/aitoroses/telar/commit/c9787889c64f34e3c0456856974d460012dd6beb))
* **std:** github-pull and github-checks page and select the merged pull the same way ([#401](https://github.com/aitoroses/telar/issues/401)) ([ed81b79](https://github.com/aitoroses/telar/commit/ed81b79c86ef5db297f46bf1aad5459c6688ccfb))
* **std:** match short head sha in githubPullObserver ([a28d149](https://github.com/aitoroses/telar/commit/a28d1498e0b132f79df01beec14240e6eecb8ffa))
* **std:** support after floor and strict pagination guard in github-checks ([#349](https://github.com/aitoroses/telar/issues/349)) ([5eb74f4](https://github.com/aitoroses/telar/commit/5eb74f477da20f5bc0c22b2a4f1779a9edd230dc))
* **telar:** honor cargo target_directory in TS tests and verify script ([#336](https://github.com/aitoroses/telar/issues/336)) ([2c8a864](https://github.com/aitoroses/telar/commit/2c8a86402b7d20956a9603e157246e892f8a5405))
* **verify:** seat fixtures with a stub runner instead of the removed bb ([46a2a7b](https://github.com/aitoroses/telar/commit/46a2a7b488a59ff75b0a51542aef33a19082b30d))


### Performance Improvements

* **cli:** use mimalloc as the global allocator ([#400](https://github.com/aitoroses/telar/issues/400)) ([2aa10a1](https://github.com/aitoroses/telar/commit/2aa10a154d7eb110334a2c02ec447102acd6c726))
* **core:** replay grows linearly in cases ([a9af920](https://github.com/aitoroses/telar/commit/a9af92029bbff4b5b62b3326fab0169dbfd21f6a))
* **explore:** telar explore 74x faster at depth 1 and 88x at depth 2 on the guild pack, same reports ([#389](https://github.com/aitoroses/telar/issues/389)) ([0e7fd79](https://github.com/aitoroses/telar/commit/0e7fd797b2db6768f31e7ab7f0b6ee6c8142faa2))


### Reverts

* **scripts:** back out the explore-lock test barrier ([#286](https://github.com/aitoroses/telar/issues/286)) ([da1986b](https://github.com/aitoroses/telar/commit/da1986bcaa798091a08794f369737d0e975716f8))


### Miscellaneous Chores

* release 0.1.0 ([1ddc790](https://github.com/aitoroses/telar/commit/1ddc790dbfde5b3a1144ca55d5f7628b3c64bf27))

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
