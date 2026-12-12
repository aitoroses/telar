/** Tests run the telar binary with the environment they choose: a seat's ambient `TELAR_*` variables never reach it. */
for (const key of Object.keys(process.env)) {
  if (key.startsWith("TELAR_")) {
    Reflect.deleteProperty(process.env, key);
  }
}
