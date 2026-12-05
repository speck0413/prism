// Screenshots for a UI review. Written by `harness design shots`; run it with the project's own
// Playwright setup (its baseURL and web server):
//   UI_SHOTS_PATHS=/,/settings npx playwright test e2e/ui-shots.spec.ts
// It saves .harness/runs/shots/<route>-<width>.png at desktop (1440) and phone (390) width.
import { test } from '@playwright/test';

const routes = (process.env.UI_SHOTS_PATHS || '/').split(',').map((r) => r.trim()).filter(Boolean);
const sizes = [
  { width: 1440, height: 900, touch: false },
  { width: 390, height: 844, touch: true },
];

for (const size of sizes) {
  for (const route of routes) {
    test(`screenshot ${route} at ${size.width}`, async ({ browser }) => {
      const context = await browser.newContext({
        viewport: { width: size.width, height: size.height },
        hasTouch: size.touch,
        isMobile: size.touch,
      });
      const page = await context.newPage();
      await page.goto(route);
      await page.waitForLoadState('networkidle');
      const name = route.replace(/[^a-z0-9]+/gi, '-').replace(/^-|-$/g, '') || 'home';
      await page.screenshot({ path: `.harness/runs/shots/${name}-${size.width}.png`, fullPage: true });
      await context.close();
    });
  }
}
