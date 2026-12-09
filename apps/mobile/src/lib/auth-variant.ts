export function mobileAuthVariant(packageName: string | undefined) {
  const development = packageName === 'com.voxtype.dictation.mobile.dev';
  return {
    variant: development ? 'development' : 'production',
    callbackUrl: development ? 'voxtype-dev://auth/callback' : 'voxtype://auth/callback',
  } as const;
}

export function usesLocalEmailSignIn(apiUrl: string, packageName: string | undefined): boolean {
  try {
    return (
      mobileAuthVariant(packageName).variant === 'development' &&
      ['localhost', '127.0.0.1', '[::1]'].includes(new URL(apiUrl).hostname)
    );
  } catch {
    return false;
  }
}
