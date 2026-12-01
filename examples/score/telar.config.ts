import { score } from "./installation.mjs";

export default score.config({
  name: "score",
  seating: {
    roles: {
      lead: { manual: true },
    },
  },
});
