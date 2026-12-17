// Sends a message the way the page's keyboard does: Enter on a desktop keyboard, the Send button
// where Return only adds a line (a touch screen). An open suggestion list still takes Enter.
const buttons = { message: '#send', 'plan-answer': '#plan-send', 'plan-idea': '#plan-go', 'run-request': '#run-start' };
async function enter(loc) {
  const page = loc.page();
  const pick = await loc.evaluate((el, buttons) => {
    const touch = matchMedia('(pointer: coarse)').matches && matchMedia('(hover: none)').matches;
    const open = ['slash', 'plan-ta'].some((id) => { const m = document.getElementById(id); return m && !m.hidden; });
    return touch && !open ? buttons[el.id] || null : null;
  }, buttons);
  if (pick) await page.locator(pick).click(); else await loc.press('Enter');
}
module.exports = { enter };
