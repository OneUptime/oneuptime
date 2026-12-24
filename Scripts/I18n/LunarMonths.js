/*
 * The months of the calendars that go by the moon, as this Node.js works them out from the moon's
 * path or from ICU's own table: too much to compute in the server for what they are used.
 *
 * A calendar is `{year, day, years}`: `day` is the day (since 1970) its year `year` begins, and
 * each number of `years` is a year. Bit n is set where its month n has 30 days, not 29. In a
 * Chinese or Korean year of 13 months the bits from 13 on hold the number of the month that is
 * repeated.
 */

const MILLISECONDS_A_DAY = 24 * 60 * 60 * 1000;

class Calendar {
  constructor(name) {
    this.format = new Intl.DateTimeFormat(`en-u-ca-${name}`, {
      timeZone: "UTC",
      year: "numeric",
      month: "numeric",
      day: "numeric",
    });
  }

  /** Year, month, whether the month is a repeated one, and the day of the month. */
  read(day) {
    const found = {};
    for (const part of this.format.formatToParts(day * MILLISECONDS_A_DAY)) {
      found[part.type] = part.value;
    }
    return {
      year: Number(found.relatedYear || found.year),
      month: parseInt(found.month, 10),
      isRepeated: found.month.endsWith("bis"),
      day: Number(found.day),
    };
  }
}

function monthsOf(name, firstDate, lastYear) {
  const calendar = new Calendar(name);
  let day = Date.parse(firstDate) / MILLISECONDS_A_DAY;
  let at = calendar.read(day);

  // On to the first day of a year.
  while (at.month !== 1 || at.day !== 1 || at.isRepeated) {
    day += 1;
    at = calendar.read(day);
  }

  const table = { year: at.year, day, years: [] };
  while (at.year <= lastYear) {
    const year = at.year;
    let bits = 0;
    let index = 0;
    while (at.year === year) {
      const isLong = calendar.read(day + 29).day === 30;
      if (isLong) {
        bits |= 1 << index;
      }
      if (at.isRepeated) {
        bits |= at.month << 13;
      }
      day += isLong ? 30 : 29;
      index += 1;
      at = calendar.read(day);
      if (at.day !== 1) {
        throw new Error(
          `${name}: a month of ${year} is neither 29 nor 30 days.`,
        );
      }
    }
    table.years.push(bits);
  }
  return table;
}

/** The years in which the Persian calendar leaves out the leap day its rule of 33 years gives. */
function persianExceptions(lastYear) {
  const calendar = new Calendar("persian");
  const years = [];
  let day = Date.parse("0622-03-22T00:00:00Z") / MILLISECONDS_A_DAY;
  let at = calendar.read(day);
  while (at.month !== 1 || at.day !== 1) {
    day += 1;
    at = calendar.read(day);
  }
  while (at.year <= lastYear) {
    const isLeapByRule = (25 * at.year + 11) % 33 < 8;
    const isLeap = calendar.read(day + 365).day === 30;
    if (isLeapByRule && !isLeap) {
      years.push(at.year);
    }
    day += isLeap ? 366 : 365;
    at = calendar.read(day);
    if (at.month !== 1 || at.day !== 1) {
      throw new Error(`persian: ${at.year} does not begin where it should.`);
    }
  }
  return years;
}

module.exports = {
  lunarMonths() {
    return {
      chinese: monthsOf("chinese", "1000-01-01T00:00:00Z", 3000),
      dangi: monthsOf("dangi", "1000-01-01T00:00:00Z", 3000),
      islamic: monthsOf("islamic", "1000-01-01T00:00:00Z", 2500),
      // Ends with ICU's table; before and after it is the civil one.
      "islamic-umalqura": monthsOf(
        "islamic-umalqura",
        "1880-01-01T00:00:00Z",
        1602,
      ),
    };
  },
  persianExceptions: () => persianExceptions(3200),
};
