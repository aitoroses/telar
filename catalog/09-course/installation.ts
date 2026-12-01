// Catalog 09. Outside software, a course (ADR 0005).
// Demands: the core with no software words; nothing in a case but the fields the installation declares.
// Roles: the author (drafts), the editor (publishes, governs the course), the reviewer (reads each draft blind).
// Work: a lesson. The author drafts it, a reviewer reads the draft blind, the editor publishes a fit draft.
// World: none. No repository, branch, check or pull request anywhere.
// Trail: the engine's trail. A lesson's final state is the record of what was published or rejected.
// Human interface: each role's debts, paid with `telar answer`.
// Measures: drafts per published lesson, time from drafting to publication, spend per role.
// Gaps: none. The prototype's gap (an order wrote a `lane` field into every case) is closed and asserted here.
import { absent, bindCase, scenario } from "telar/scenario";
import {
  answer,
  authorize,
  childrenEnded,
  childrenEndedIn,
  contract,
  defineClass,
  defineInstallation,
  engine,
  fields,
  fromAnswer,
  installation,
  openChild,
  protocol,
  role,
  set,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const author = role("author", { view: "lineage" });
const editor = role("editor", { view: "all" });
const reviewer = role("reviewer", { view: "blind" });
const editorsWord = defineClass("editors-word", { authorized: [editor] });

const draftAnswer = contract("draft", { draft: nonEmpty });
const readingNotes = contract(
  "reading-notes",
  t.union({ Fit: { notes: nonEmpty }, Unfit: { notes: nonEmpty } }),
);
const editorsDecision = contract("editors-decision", t.union({ Publish: {} }));
const endCourse = contract("end-course", t.union({ End: {} }));

const readingData = fields({ draft: nonEmpty, notes: engine(t.optional(nonEmpty)) });
const reading = protocol("reading", {
  states: ["reading", "fit", "unfit"],
  start: "reading",
  final: ["fit", "unfit"],
  data: readingData,
  steps: [
    step("fit", {
      from: "reading",
      to: "fit",
      needs: [answer(reviewer, readingNotes, ["Fit"])],
      then: [set(readingData.notes, fromAnswer("notes"))],
    }),
    step("unfit", {
      from: "reading",
      to: "unfit",
      needs: [answer(reviewer, readingNotes, ["Unfit"])],
      then: [set(readingData.notes, fromAnswer("notes"))],
    }),
  ],
});

const lessonData = fields({ topic: nonEmpty, draft: engine(t.optional(nonEmpty)) });
const lesson = protocol("lesson", {
  states: ["drafting", "in-review", "published", "rejected"],
  start: "drafting",
  final: ["published", "rejected"],
  data: lessonData,
  children: [reading],
  steps: [
    step("draft", {
      from: "drafting",
      to: "in-review",
      needs: [answer(author, draftAnswer)],
      then: [
        set(lessonData.draft, fromAnswer("draft")),
        openChild(reading, { for: reviewer, data: { draft: fromAnswer("draft") } }),
      ],
    }),
    step("publish", {
      from: "in-review",
      to: "published",
      needs: [
        childrenEndedIn(reading, "fit", { allowEmpty: false }),
        answer(editor, editorsDecision, ["Publish"]),
        authorize(editorsWord),
      ],
    }),
    step("reject", {
      from: "in-review",
      to: "rejected",
      needs: [childrenEndedIn(reading, "unfit", { allowEmpty: false })],
    }),
  ],
});

const course = protocol("course", {
  states: ["running", "ended"],
  start: "running",
  final: ["ended"],
  data: fields({ title: nonEmpty }),
  children: [lesson],
  steps: [
    step("end", {
      from: "running",
      to: "ended",
      needs: [answer(editor, endCourse, ["End"]), childrenEnded({ allowEmpty: true })],
      optional: true,
    }),
  ],
});

const softwareWords = { lane: absent, repo: absent, spec: absent, branch: absent };

export const ethics = defineInstallation({
  name: "ethics",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: editorsWord,
      roles: [author, editor, reviewer],
      classes: [editorsWord],
      root: course,
      protocols: [course, lesson, reading],
      roster: { seating: {}, bindings: { editor: { by: "all" } }, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => {
    const drafted = (id: string, title: string) =>
      scenario({
        id,
        title,
        stories: ["catalog-09"],
        spec,
        world: { clockStart: "2026-01-01T00:00:00Z" },
      })
        .open("$course", { protocol: course, data: { title: "Ethics 101" } })
        .open("$lesson", { protocol: lesson, parent: "$course", data: { topic: "Consent" } })
        .bindSeat("$author", { binding: "case", role: author, case: "$lesson" })
        .bindSeat("$editor", { binding: "all", role: editor })
        .answer(
          {
            case: "$lesson",
            seat: "$author",
            payload: { draft: "Consent is a yes given freely." },
          },
          {
            bind: { $reading: bindCase(reading, { parent: "$lesson" }) },
            expect: {
              states: { $lesson: "in-review", $reading: "reading" },
              data: {
                $course: { title: "Ethics 101", ...softwareWords },
                $lesson: {
                  topic: "Consent",
                  draft: "Consent is a yes given freely.",
                  ...softwareWords,
                },
                $reading: { draft: "Consent is a yes given freely.", ...softwareWords },
              },
              trail: {
                contains: [
                  {
                    kind: "case-opened",
                    case: "$reading",
                    protocol: "reading",
                    for_role: "reviewer",
                  },
                ],
              },
            },
          },
        )
        .bindSeat(
          "$reviewer",
          { binding: "case", role: reviewer, case: "$reading" },
          {
            expect: {
              seatDebts: { $reviewer: [{ case: "$reading", shape: "reading-notes" }], $editor: [] },
              views: {
                $reviewer: { visibleCases: ["$reading", "$lesson"], hiddenCases: ["$course"] },
              },
            },
          },
        );
    return [
      drafted(
        "ethics/published-on-the-editors-word",
        "a draft read blind and found fit is published only on the editor's word",
      )
        .answer(
          { case: "$lesson", seat: "$editor", payload: { _tag: "Publish" } },
          {
            expect: {
              result: { ok: false, code: "OPEN_CHILDREN_REMAIN" },
              states: { $lesson: "in-review" },
            },
          },
        )
        .answer(
          {
            case: "$reading",
            seat: "$reviewer",
            payload: { _tag: "Fit", notes: "Clear and short." },
          },
          {
            expect: {
              states: { $reading: "fit", $lesson: "in-review" },
              phases: { $reading: "closed", $lesson: "open" },
              data: { $reading: { notes: "Clear and short." } },
              seatDebts: { $editor: [{ case: "$lesson", shape: "editors-decision" }] },
            },
          },
        )
        .answer(
          { case: "$lesson", seat: "$editor", payload: { _tag: "Publish" } },
          { expect: { states: { $lesson: "published" }, phases: { $lesson: "closed" } } },
        )
        .answer(
          { case: "$course", seat: "$editor", payload: { _tag: "End" } },
          { expect: { states: { $course: "ended" }, phases: { $course: "closed" } } },
        )
        .build(),
      drafted(
        "ethics/unfit-draft-rejected",
        "a draft the reviewer finds unfit is rejected and the editor owes nothing",
      )
        .answer(
          { case: "$reading", seat: "$author", payload: { _tag: "Fit", notes: "Mine is great." } },
          {
            expect: {
              result: { ok: false, code: "SEAT_NOT_ELIGIBLE" },
              states: { $reading: "reading" },
            },
          },
        )
        .answer(
          { case: "$reading", seat: "$reviewer", payload: { _tag: "Unfit", notes: "Too long." } },
          {
            expect: {
              states: { $reading: "unfit", $lesson: "rejected" },
              phases: { $lesson: "closed" },
              data: { $reading: { notes: "Too long." } },
              seatDebts: { $editor: [{ case: "$course", shape: "end-course" }] },
            },
          },
        )
        .build(),
    ];
  },
});

export const { declare, call } = ethics;
