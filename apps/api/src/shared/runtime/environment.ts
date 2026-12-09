export type ApiEnvironment = 'development' | 'production';

export function apiEnvironment(apiUrl: string): ApiEnvironment {
  try {
    const hostname = new URL(apiUrl).hostname;
    return ['localhost', '127.0.0.1', '[::1]'].includes(hostname) ? 'development' : 'production';
  } catch {
    return 'production';
  }
}

export function localEmailSignInAllowed(apiUrl: string, requestUrl: string): boolean {
  return apiEnvironment(apiUrl) === 'development' && apiEnvironment(requestUrl) === 'development';
}
