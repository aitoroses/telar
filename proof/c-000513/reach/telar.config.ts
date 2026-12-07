import { acme as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { roles: { worker: { manual: true } } },
  initialCases: [{ kind: "open", protocol: "work", data: { repo: "api", head: "d4606e8e" } }] } as never);
