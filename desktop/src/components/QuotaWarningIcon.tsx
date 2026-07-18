/** Approaching/exhausted live quota warning: amber triangle with an exclamation mark. */
export function QuotaWarningIcon() {
  return (
    <svg
      className="quota-warning-icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M12 3 22 21H2Z" />
      <path d="M12 9v5" />
      <path d="M12 18h.01" />
    </svg>
  );
}
