export const NUM_MORE: number = 0;
export const NUM_END: number = 1;
export const NUM_BAD: number = 2;

const NUM_SIGN = 0;
const NUM_ZERO = 1;
const NUM_INT = 2;
const NUM_DOT = 3;
const NUM_FRAC = 4;
const NUM_EXP_SIGN = 5;
const NUM_EXP_FIRST = 6;
const NUM_EXP = 7;

const isDigit = (c: number): boolean => c >= 48 && c <= 57;
const isExp = (c: number): boolean => c === 101 || c === 69;

export class NumberLexer {
  val = 0;
  plain = true;
  private state = NUM_INT;

  start(c: number): void {
    if (c === 45) {
      this.state = NUM_SIGN;
      this.val = 0;
      this.plain = false;
    } else if (c === 48) {
      this.state = NUM_ZERO;
      this.val = 0;
      this.plain = true;
    } else {
      this.state = NUM_INT;
      this.val = c - 48;
      this.plain = true;
    }
  }

  canEnd(): boolean {
    return (
      this.state !== NUM_SIGN &&
      this.state !== NUM_DOT &&
      this.state !== NUM_EXP_SIGN &&
      this.state !== NUM_EXP_FIRST
    );
  }

  private move(next: number, plain = true): number {
    this.state = next;
    if (!plain) this.plain = false;
    return NUM_MORE;
  }

  step(c: number): number {
    switch (this.state) {
      case NUM_SIGN:
        if (c === 48) return this.move(NUM_ZERO);
        return c >= 49 && c <= 57 ? this.move(NUM_INT) : NUM_BAD;
      case NUM_ZERO:
        if (c === 46) return this.move(NUM_DOT, false);
        if (isExp(c)) return this.move(NUM_EXP_SIGN, false);
        return isDigit(c) ? NUM_BAD : NUM_END;
      case NUM_INT:
        if (isDigit(c)) {
          if (this.plain) {
            const next = this.val * 10 + (c - 48);
            this.val = next <= Number.MAX_SAFE_INTEGER ? next : Number.MAX_SAFE_INTEGER + 1;
          }
          return NUM_MORE;
        }
        if (c === 46) return this.move(NUM_DOT, false);
        return isExp(c) ? this.move(NUM_EXP_SIGN, false) : NUM_END;
      case NUM_DOT:
        return isDigit(c) ? this.move(NUM_FRAC) : NUM_BAD;
      case NUM_FRAC:
        if (isDigit(c)) return NUM_MORE;
        return isExp(c) ? this.move(NUM_EXP_SIGN) : NUM_END;
      case NUM_EXP_SIGN:
        if (c === 43 || c === 45) return this.move(NUM_EXP_FIRST);
        return isDigit(c) ? this.move(NUM_EXP) : NUM_BAD;
      case NUM_EXP_FIRST:
        return isDigit(c) ? this.move(NUM_EXP) : NUM_BAD;
      default:
        return isDigit(c) ? NUM_MORE : NUM_END;
    }
  }
}
