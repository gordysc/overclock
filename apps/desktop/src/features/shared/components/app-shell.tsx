/**
 * Renders the workbench's outermost layout.
 *
 * It shows a placeholder message until target discovery exists.
 *
 * @returns The main landmark that fills the window.
 */
export function AppShell() {
  return (
    <main className="grid min-h-screen place-content-center gap-2 text-center">
      <h1 className="text-3xl font-bold">Overclock</h1>
      <p>Target discovery is not available yet.</p>
    </main>
  );
}
