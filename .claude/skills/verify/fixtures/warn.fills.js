// A guild installation whose install:warn fill returns one warning.
const NAME = "guild";
const FILLS = ["install:warn"];
function fill(frame) {
  return [{ path: "release.published", message: "release.published is on but the repo has no published releases", fix: "publish a release or turn release.published off" }];
}
