import { acme as installation } from "./installation.ts";
export default installation.config({
  name: "acme",
  initialCases: [
    { kind: "open", protocol: "desk", data: {} },
    { kind: "open", protocol: "decide", data: {} },
    { kind: "open", protocol: "task", data: {} },
    { kind: "open", protocol: "stall", data: {} },
  ],
  seating: { runner: "acme/runner/fake/1", roles: { owner: { manual: true } } },
} as never);
