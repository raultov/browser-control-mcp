function outer() {
  const a = 1;
  window.result = a + 2;
}
function caller() {
  outer();
  window.after = 1;
}
async function waits() {
  await new Promise(r => setTimeout(r, 300));
  window.waited = 1;
}
function idle() {
  window.idle = 1;
}
