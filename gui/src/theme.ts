import { createTheme, type CSSVariablesResolver } from '@mantine/core';

export const theme = createTheme({
  primaryColor: 'teal',
  // Shade 9 keeps white text on filled buttons, and checked radios against
  // white, above WCAG AA contrast; the default shade 6 does not.
  primaryShade: 9,
  defaultRadius: 'sm',
  fontFamily: 'system-ui, sans-serif',
  headings: { fontFamily: 'system-ui, sans-serif' },
});

/**
 * Subtle buttons hover on teal shade 2 by default, which leaves their shade 9
 * text at 3.8:1. Shade 0 keeps it above 4.5:1.
 */
export const cssVariables: CSSVariablesResolver = () => ({
  variables: {},
  light: { '--mantine-color-teal-light-hover': 'var(--mantine-color-teal-0)' },
  dark: {},
});
