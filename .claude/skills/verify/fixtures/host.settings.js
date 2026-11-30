initialCases: [
  { kind: "open", protocol: "p", data: { project: "alpha" } },
  { kind: "open", protocol: "p", data: { project: "beta" } },
],
seating: { runner: "fixture/runner/stub/1", roles: { lead: { binding: "all" } } },
checks: { command: ["@SCRATCH@/check.sh"] },
