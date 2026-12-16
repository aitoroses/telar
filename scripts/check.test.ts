import assert from "node:assert/strict";
import { test } from "node:test";
import { run } from "./check.ts";

await test("short recipes crossing the goal together report once during the slow step", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const messages: string[] = [];
  t.mock.method(console, "error", (s: string) => messages.push(s));
  let elapsed = 0;
  const code = await run(
    [["lint"], ["test"]],
    async () => {
      elapsed += 31000;
      t.mock.timers.tick(31000);
      if (elapsed === 31000) assert.deepEqual(messages, []);
      else
        assert.match(
          messages.join(" "),
          /Optimization required.*just check reached 60s.*time just test\./,
        );
      return 0;
    },
    () => elapsed,
  );
  assert.equal(code, 0);
  assert.equal(messages.length, 2);
  assert.match(messages.join(" "), /total 62.00s/);
});

await test("CI receives one actionable notice with the exact flags and preserves failure", async (t) => {
  const messages: string[] = [];
  t.mock.method(console, "error", (s: string) => messages.push(s));
  const args = ["test", "--all"];
  const previous = process.env["GITHUB_ACTIONS"];
  process.env["GITHUB_ACTIONS"] = "true";
  try {
    let ms = 0;
    const code = await run(
      [args],
      async (actual) => {
        assert.deepEqual(actual, args);
        ms = 60001;
        return 7;
      },
      () => ms,
    );
    assert.equal(code, 7);
    assert.match(messages.join(" "), /^::notice .*Every edit waits.*time just test --all/);
  } finally {
    if (previous === undefined) delete process.env["GITHUB_ACTIONS"];
    else process.env["GITHUB_ACTIONS"] = previous;
  }
});
