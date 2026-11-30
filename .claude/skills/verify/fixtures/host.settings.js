initialCases: [
  { kind: "open", protocol: "p", data: { project: "alpha" } },
  { kind: "open", protocol: "p", data: { project: "beta" } },
],
seating: { runner: "bb", bbBin: "@SCRATCH@/bb.sh", roles: { lead: { binding: "all" } } },
checks: { command: ["@SCRATCH@/check.sh"] },
