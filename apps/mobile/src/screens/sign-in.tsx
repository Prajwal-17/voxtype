import { useState } from 'react';
import { Image, TextInput, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { nativeTheme } from '@voxtype/shared';
import { Action, Loader, Text } from '../components/primitives';
import { styles as ui } from '../components/styles';
import { useAppState } from '../state/app-state';
import { usesLocalEmailSignIn } from '../lib/auth-variant';
import { API_URL } from '../lib/mobile-api';
// eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-unsafe-assignment
const logo = require('../../assets/icon.png');
export function SignInScreen() {
  const app = useAppState(),
    insets = useSafeAreaInsets();
  const [email, setEmail] = useState('');
  const local = usesLocalEmailSignIn(API_URL, app.snapshot?.appHealth?.packageName);
  if (app.loading) {
    return (
      <View
        style={{
          flex: 1,
          justifyContent: 'center',
          paddingTop: insets.top,
          paddingBottom: insets.bottom,
          backgroundColor: nativeTheme.colors.background,
        }}
      >
        <Loader />
      </View>
    );
  }
  return (
    <View
      style={{
        flex: 1,
        padding: 24,
        paddingTop: insets.top + 24,
        justifyContent: 'center',
        gap: 24,
        backgroundColor: nativeTheme.colors.background,
      }}
    >
      <Image
        source={logo as import('react-native').ImageSourcePropType}
        style={{ width: 48, height: 48, borderRadius: 12 }}
        accessibilityLabel="VoxType"
      />
      <Text accessibilityRole="header" style={ui.heading}>
        Sign in
      </Text>
      {local && (
        <View style={{ gap: 8 }}>
          <Text>Email</Text>
          <TextInput
            accessibilityLabel="Email"
            value={email}
            onChangeText={setEmail}
            placeholder="you@example.com"
            keyboardType="email-address"
            autoComplete="email"
            autoCapitalize="none"
            autoCorrect={false}
            maxLength={254}
            editable={!app.busy}
            returnKeyType="go"
            onSubmitEditing={() => {
              if (!app.busy && email.trim()) void app.login(email.trim());
            }}
            placeholderTextColor={nativeTheme.colors.textMuted}
            style={{
              minHeight: 48,
              borderWidth: 1,
              borderColor: nativeTheme.colors.border,
              borderRadius: 10,
              paddingHorizontal: 14,
              fontFamily: 'MonaSansRegular',
              fontSize: 15,
              color: nativeTheme.colors.text,
              backgroundColor: nativeTheme.colors.surface,
            }}
          />
        </View>
      )}
      <Action
        label={
          app.busy
            ? local
              ? 'Signing in'
              : 'Waiting for Google'
            : local
              ? 'Continue with email'
              : 'Continue with Google'
        }
        disabled={app.busy || !app.available || (local && !email.trim())}
        onPress={() => void app.login(local ? email.trim() : undefined)}
      />
      {app.message && <Text accessibilityLiveRegion="polite">{app.message.text}</Text>}
      {!app.available && <Text style={ui.muted}>Open the installed Android app to sign in.</Text>}
    </View>
  );
}
