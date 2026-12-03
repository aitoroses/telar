# Build

The `telar/build` entry point bundles a TypeScript or ESM [installation](../learn/01-why-telar.md#installation) entry file into a single stamped module for [`telar build`](cli.md#telar-build). It runs in Node.js and uses the optional peer dependency `rolldown` (`^1.3.4`).

## Exports

### `buildModule`

```ts
import { buildModule } from "telar/build";

buildModule satisfies (entry: string) => Promise<string>;
```

Bundles `entry` into one minified ESM module (`platform: "neutral"`, `treeshake: { moduleSideEffects: false }`), keeping `telar/spec`, `telar/std`, and `telar/scenario` external, and prepends `${SDK_STAMP}@aitoroses/telar@<version>\n`.

- **Parameters**: `entry` — path to the installation entry module.
- **Returns**: `Promise<string>` resolving to the stamped ESM source text.
- **Errors**: throws `TELAR_MODULE_NO_ROLLDOWN` when the optional peer `rolldown` is not installed; throws an `Error` if `entry` emits more than one chunk or if `@aitoroses/telar`'s `package.json` cannot be read.

See [Installation](../learn/01-why-telar.md#installation) and [`telar-module`](cli.md#telar-module).

<a id="sdk_stamp"></a>

### `SDK_STAMP`

```ts
import { SDK_STAMP } from "telar/build";

SDK_STAMP satisfies "// telar-sdk ";
```

Line prefix (`"// telar-sdk "`) that [`buildModule`](#buildmodule) writes on line 1 of every bundled installation module. [`telar build`](cli.md#telar-build) checks this prefix and the `@aitoroses/telar@<version>` suffix that follows it, refusing mismatches with `BUILD_SDK`.

See [Installation](../learn/01-why-telar.md#installation).
