// Helpers that probe.html (a <script src>) and probe-worker.js
// (importScripts) load from a script of their own, so the browser names
// this file as where their console messages and errors come from (#207);
// used by tests/differential/target_matrix.py.
self.probeLib = {
  log(token) { console.log('probe-lib-log ' + token); },
  throwLater(token) {
    setTimeout(function probeLibThrower() { throw new Error('probe-lib-throw ' + token); });
  },
  // A thrown value that is not an error (#219).
  throwValue(token) {
    setTimeout(function probeValueThrower() { throw 'probe-value ' + token; });
  },
  // The same error `count` times at once: several in one millisecond (#218).
  burst(token, count) {
    for (let k = 0; k < count; k++) {
      setTimeout(function probeBurstThrower() { throw new Error('probe-burst ' + token); });
    }
  },
  // An unhandled rejection whose reason is null (#223).
  rejectNull() {
    setTimeout(function probeNullRejecter() { Promise.reject(null); });
  },
  // What the owner sees of the tab's emulation and network switch.
  env() {
    const intl = Intl.DateTimeFormat().resolvedOptions();
    // A worker has no media.
    const media = self.matchMedia && {dark: matchMedia('(prefers-color-scheme: dark)').matches,
      reduce: matchMedia('(prefers-reduced-motion: reduce)').matches, print: matchMedia('print').matches};
    return JSON.stringify({ua: navigator.userAgent, tz: intl.timeZone, locale: intl.locale, online: navigator.onLine, media});
  },
  // The position a window reads (`lat,lon`), or why it read none.
  geo(answer) {
    navigator.geolocation.getCurrentPosition(p => answer(p.coords.latitude + ',' + p.coords.longitude),
      e => answer('denied ' + e.code), {timeout: 5000});
  },
};
