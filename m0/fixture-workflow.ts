// Loaded by the T3 fixture runtime, which provides the workflow DSL globals.
const { workflow, step, ask, stop } = T3;

export default workflow(
  "forgecrade-m0",
  { version: 1, payload: Schema.Struct({ threadId: Schema.String }) },
  Effect.fn(function* (payload) {
    const evidence = yield* step(
      "snapshot",
      { returns: Schema.String },
      Effect.succeed(payload.threadId),
    );
    const answer = yield* ask("review", {
      title: "Record the synthetic M0 fixture?",
      choices: ["Record", "Hold"],
    });
    if (Option.isNone(answer) || answer.value.choice !== "Record") {
      return yield* stop("held back");
    }
    return { evidence, approved: true };
  }),
);
