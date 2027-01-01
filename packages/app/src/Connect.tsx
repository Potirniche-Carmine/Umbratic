import React, {useEffect, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import Svg, {Path} from 'react-native-svg';
import {CircleDot} from './Avatar';
import {mono} from './colors';
import {themed, useTheme} from './theme';
import {AnimatedChevron, Button, CommandBox, Hoverable, SteadyText} from './controls';
import {Dialog, SingleLineInput} from './Dialog';
import {copyText, linux, noFocusRing, onReturn, openLink} from './host';
import {Icon} from './Icon';
import {Spin} from './motion';
import type {Provider, ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

const LOGO_PATH = 'M 9.655 12.829 C 7.237 15.500, 7.085 551.874, 9.500 557.654 C 10.370 559.736, 11 564.320, 11 568.563 C 11 572.588, 11.450 576.160, 12 576.500 C 12.550 576.840, 13.016 579.229, 13.035 581.809 C 13.055 584.389, 13.714 587.625, 14.500 589 C 15.286 590.375, 15.959 593.075, 15.996 595 C 16.033 596.925, 16.724 599.374, 17.532 600.441 C 18.339 601.509, 19 603.845, 19 605.632 C 19 607.420, 19.450 609.160, 20 609.500 C 20.550 609.840, 21.014 611.554, 21.032 613.309 C 21.049 615.064, 21.724 617.374, 22.532 618.441 C 23.339 619.509, 24.014 621.534, 24.032 622.941 C 24.049 624.349, 24.724 626.374, 25.532 627.441 C 26.339 628.509, 27 630.395, 27 631.632 C 27 632.870, 27.450 634.160, 28 634.500 C 28.550 634.840, 29 636.161, 29 637.437 C 29 638.712, 29.675 640.315, 30.500 641 C 31.325 641.685, 32 642.871, 32 643.636 C 32 644.401, 32.421 645.809, 32.936 646.764 C 35.037 650.662, 37 655.381, 37 656.531 C 37 657.204, 37.675 658.315, 38.500 659 C 39.325 659.685, 40 661.315, 40 662.622 C 40 663.930, 40.450 665, 41 665 C 41.550 665, 42 665.845, 42 666.878 C 42 667.910, 42.675 669.315, 43.500 670 C 44.325 670.685, 45 672.067, 45 673.073 C 45 674.078, 45.567 675.260, 46.260 675.700 C 46.953 676.140, 48.405 678.188, 49.487 680.250 C 50.569 682.313, 51.802 684, 52.227 684 C 52.652 684, 53 684.845, 53 685.878 C 53 686.910, 53.634 688.281, 54.408 688.924 C 55.182 689.566, 56.553 691.646, 57.455 693.546 C 58.356 695.446, 59.523 697, 60.047 697 C 60.571 697, 61 697.441, 61 697.981 C 61 700.269, 74.701 718.738, 84.382 729.500 C 87.351 732.800, 91.742 737.779, 94.140 740.565 C 96.538 743.351, 100.510 747.176, 102.967 749.065 C 105.425 750.954, 109.046 754.075, 111.016 756 C 112.986 757.925, 117.725 762.193, 121.549 765.484 C 125.372 768.776, 142 784.772, 158.500 801.032 C 175 817.291, 191.425 833.042, 195 836.033 C 198.575 839.023, 211.868 851.602, 224.539 863.985 C 237.211 876.368, 252.671 891.225, 258.895 897 C 265.119 902.775, 284.470 921.675, 301.899 939 C 319.327 956.325, 336.042 972.707, 339.043 975.404 C 342.044 978.100, 352.624 988.338, 362.553 998.154 C 374.930 1010.390, 381.296 1016, 382.803 1016 L 385 1016 385 946.562 L 385 877.125 365.250 857.705 C 354.388 847.024, 342.125 835.434, 338 831.949 C 333.875 828.464, 322.992 818.110, 313.815 808.939 C 304.639 799.768, 293.164 788.755, 288.315 784.466 C 283.467 780.177, 269.855 767.248, 258.067 755.735 C 246.279 744.222, 232.104 730.728, 226.567 725.748 C 221.030 720.767, 212.624 712.937, 207.888 708.346 C 203.151 703.756, 198.775 700, 198.163 700 C 196.557 700, 161 664.365, 161 662.755 C 161 662.013, 159.200 659.648, 157 657.500 C 154.800 655.352, 152.993 653.123, 152.984 652.547 C 152.975 651.971, 151.625 649.977, 149.984 648.114 C 148.343 646.252, 147 644.162, 147 643.469 C 147 642.777, 145.883 641.150, 144.517 639.855 C 143.152 638.560, 142.027 636.989, 142.017 636.364 C 141.996 634.935, 140.125 631.352, 137.381 627.486 C 136.216 625.844, 134.948 623.487, 134.564 622.250 C 134.180 621.012, 133.446 620, 132.933 620 C 132.420 620, 132 619.190, 132 618.200 C 132 617.210, 131.474 615.874, 130.832 615.232 C 129.671 614.071, 127.331 608.315, 126.470 604.503 C 126.223 603.405, 125.565 602.355, 125.010 602.170 C 124.454 601.985, 124 600.351, 124 598.539 C 124 596.727, 123.325 594.685, 122.500 594 C 121.675 593.315, 121 591.894, 121 590.842 C 121 589.790, 120.288 587.842, 119.417 586.514 C 118.537 585.171, 118.108 583.235, 118.451 582.154 C 118.813 581.013, 118.435 579.578, 117.534 578.677 C 116.690 577.833, 116 575.591, 116 573.694 C 116 571.797, 115.325 569.685, 114.500 569 C 113.511 568.179, 113 565.944, 113 562.437 C 113 559.511, 112.550 556.840, 112 556.500 C 111.450 556.160, 111 552.969, 111 549.409 C 111 545.849, 110.325 541.320, 109.500 539.346 C 108.183 536.193, 108 510.174, 108 325.878 L 108 116 230.800 116 C 324.978 116, 353.880 115.720, 354.800 114.800 C 356.530 113.070, 356.530 13.930, 354.800 12.200 C 353.876 11.276, 314.234 11, 182.455 11 C 17.922 11, 11.246 11.071, 9.655 12.829 M 454.497 12.250 C 453.656 14.638, 453.430 113.017, 454.262 114.504 C 454.998 115.819, 469.999 116, 578.550 116 L 702 116 702 326.486 C 702 455.842, 701.634 538.615, 701.050 541.236 C 700.527 543.581, 699.616 548.425, 699.026 552 C 696.832 565.298, 696.167 568.568, 695.097 571.315 C 694.494 572.863, 694 575.424, 694 577.006 C 694 578.588, 693.550 580.160, 693 580.500 C 692.450 580.840, 692 582.386, 692 583.937 C 692 585.487, 691.325 587.315, 690.500 588 C 689.675 588.685, 689 590.248, 689 591.474 C 689 592.699, 687.875 595.818, 686.500 598.404 C 685.125 600.990, 684 603.677, 684 604.376 C 684 606.226, 673.163 627.944, 670.374 631.683 C 669.068 633.434, 668 635.516, 668 636.311 C 668 637.105, 667.325 638.315, 666.500 639 C 665.675 639.685, 665 640.799, 665 641.476 C 665 642.154, 663.875 643.922, 662.500 645.405 C 661.125 646.889, 660 648.437, 660 648.845 C 660 649.253, 657.750 652.248, 655 655.500 C 652.250 658.752, 650 661.900, 650 662.494 C 650 664.048, 615.629 698, 614.055 698 C 613.332 698, 605.261 705.326, 596.120 714.280 C 586.979 723.234, 577.025 732.749, 574 735.423 C 570.975 738.097, 559.014 749.463, 547.419 760.680 C 535.824 771.897, 525.249 781.798, 523.919 782.683 C 522.589 783.567, 511.825 793.827, 500 805.483 C 488.175 817.139, 476.925 827.745, 475 829.052 C 473.075 830.359, 462.275 840.598, 451 851.806 C 439.725 863.013, 429.259 872.830, 427.743 873.621 L 424.987 875.058 425.243 945.279 C 425.481 1010.338, 425.624 1015.500, 427.184 1015.500 C 428.110 1015.500, 437.591 1006.950, 448.253 996.500 C 467.398 977.736, 472.286 973.167, 479.046 967.714 C 480.946 966.182, 494.200 953.332, 508.500 939.160 C 522.800 924.987, 536.623 911.710, 539.218 909.655 C 541.813 907.600, 558.269 891.650, 575.788 874.209 C 593.307 856.769, 610.759 839.818, 614.571 836.540 C 618.382 833.263, 638.641 813.575, 659.591 792.790 C 680.541 772.006, 698.316 754.989, 699.091 754.976 C 700.696 754.950, 723 732.836, 723 731.272 C 723 730.709, 725.925 726.987, 729.500 723 C 733.075 719.013, 736 715.199, 736 714.525 C 736 713.851, 737.350 712.265, 739 711 C 740.650 709.735, 742 708.266, 742 707.734 C 742 707.203, 743.575 704.622, 745.500 702 C 747.425 699.378, 749.018 696.842, 749.041 696.366 C 749.063 695.890, 750.413 693.942, 752.041 692.038 C 753.668 690.134, 755 687.996, 755 687.288 C 755 686.579, 755.450 686, 756 686 C 756.550 686, 757 685.127, 757 684.059 C 757 682.991, 757.403 681.869, 757.896 681.564 C 758.792 681.010, 761.211 676.699, 765.646 667.750 C 771.989 654.950, 773 652.721, 773 651.530 C 773 650.823, 773.675 649.685, 774.500 649 C 775.325 648.315, 776 646.948, 776 645.961 C 776 644.974, 776.478 644.007, 777.063 643.812 C 777.648 643.617, 778.264 642.198, 778.433 640.659 C 778.602 639.119, 779.249 637.351, 779.870 636.730 C 780.492 636.108, 781 634.613, 781 633.407 C 781 632.201, 781.675 630.955, 782.500 630.638 C 783.441 630.277, 784 628.748, 784 626.531 C 784 624.589, 784.450 623, 785 623 C 785.550 623, 786 621.480, 786 619.622 C 786 617.765, 786.675 615.685, 787.500 615 C 788.346 614.298, 789 612.118, 789 610 C 789 607.882, 789.654 605.702, 790.500 605 C 791.458 604.205, 792 601.993, 792 598.878 C 792 596.195, 792.450 594, 793 594 C 793.550 594, 794 591.805, 794 589.122 C 794 586.007, 794.542 583.795, 795.500 583 C 796.537 582.139, 797 579.849, 797 575.578 C 797 571.967, 797.519 568.882, 798.250 568.154 C 798.938 567.468, 799.886 562.541, 800.358 557.204 C 801.736 541.625, 802.242 13.997, 800.881 12.357 C 799.278 10.425, 455.177 10.318, 454.497 12.250 M 209 373.791 C 209 486.540, 209.344 546.944, 209.990 547.590 C 210.535 548.135, 211.044 551.369, 211.121 554.776 C 211.208 558.651, 211.774 561.397, 212.630 562.108 C 213.384 562.733, 214.014 565.102, 214.032 567.372 C 214.049 569.643, 214.724 572.374, 215.532 573.441 C 216.339 574.509, 217 576.845, 217 578.632 C 217 580.420, 217.450 582.160, 218 582.500 C 218.550 582.840, 219 583.959, 219 584.988 C 219 586.016, 219.675 587.532, 220.500 588.357 C 221.325 589.182, 222 590.959, 222 592.306 C 222 593.653, 222.695 595.332, 223.546 596.038 C 224.396 596.743, 224.872 597.890, 224.605 598.587 C 224.338 599.284, 224.767 600.392, 225.559 601.049 C 226.352 601.707, 227 603.104, 227 604.154 C 227 605.204, 227.675 606.322, 228.500 606.638 C 229.325 606.955, 230 607.958, 230 608.867 C 230 609.776, 231.125 611.734, 232.500 613.217 C 233.875 614.699, 235 616.426, 235 617.053 C 235 617.680, 236.800 620.238, 239 622.737 C 241.200 625.237, 243 627.824, 243 628.486 C 243 629.882, 290.107 676.356, 299.486 684.214 C 302.956 687.121, 322.802 706.457, 343.588 727.183 C 375.627 759.129, 381.657 764.719, 383.191 763.898 C 384.908 762.979, 385 759.652, 385 698.764 L 385 634.598 363.235 613.049 C 351.265 601.197, 338.102 588.348, 333.985 584.496 C 329.868 580.644, 325.600 576.321, 324.500 574.890 C 321.121 570.493, 316 559.209, 316 556.158 C 316 555.036, 315.550 553.840, 315 553.500 C 314.450 553.160, 314 551.304, 314 549.375 C 314 547.447, 313.437 544.886, 312.750 543.684 C 311.769 541.970, 311.392 504.923, 311 371.500 L 310.500 201.500 259.750 201.241 L 209 200.982 209 373.791 M 497 371.809 C 497 520.446, 496.809 542.870, 495.532 544.559 C 494.724 545.626, 494.035 548.300, 494 550.500 C 493.965 552.700, 493.276 555.374, 492.468 556.441 C 491.661 557.509, 491 559.127, 491 560.037 C 491 562.176, 488.353 567.638, 485.358 571.683 C 484.061 573.434, 483 575.387, 483 576.023 C 483 576.659, 469.950 590.164, 454 606.034 L 425 634.889 425 698.476 C 425 753.519, 425.198 762.139, 426.471 762.627 C 428.784 763.515, 445.800 747.765, 490.889 703 C 504.462 689.525, 517.352 677.176, 519.534 675.557 C 525.393 671.211, 567.466 629.373, 569.099 626.270 C 569.869 624.806, 571.513 622.505, 572.750 621.157 C 573.987 619.810, 575 617.922, 575 616.961 C 575 616, 575.675 614.955, 576.500 614.638 C 577.325 614.322, 578 613.149, 578 612.031 C 578 610.914, 578.348 610, 578.773 610 C 579.198 610, 580.375 608.313, 581.389 606.250 C 582.403 604.188, 583.855 601.306, 584.616 599.846 C 585.377 598.386, 586 596.473, 586 595.596 C 586 594.718, 586.450 594, 587 594 C 587.550 594, 588 592.861, 588 591.469 C 588 590.076, 588.675 588.678, 589.500 588.362 C 590.429 588.005, 591 586.483, 591 584.362 C 591 582.240, 591.571 580.718, 592.500 580.362 C 593.472 579.988, 594 578.438, 594 575.952 C 594 573.843, 594.450 571.840, 595 571.500 C 595.550 571.160, 596 568.714, 596 566.063 C 596 563, 596.546 560.791, 597.500 560 C 598.559 559.121, 599 556.793, 599 552.078 C 599 548.405, 599.465 544.935, 600.033 544.367 C 601.111 543.289, 601.500 203.618, 600.425 201.878 C 600.124 201.392, 576.909 201, 548.441 201 L 497 201 497 371.809';

/** What the engine is doing with a CLI, as its row says it. */
const BUSY = {installing: 'Installing…', updating: 'Updating…', signingIn: 'Finish signing in in your browser…', signingOut: 'Signing out…'};

/** Minimum wait after a manual refresh completes before another can be started. */
export const REFRESH_COOLDOWN_MS = 8000;

/** The command that does in a terminal what the row could not do from here, or adds a provider to a CLI on free models alone. */
function terminalCommand(provider: Provider): string {
  if (!provider.installed) return provider.install;
  return provider.signedIn && (provider.error || !provider.freeOnly) ? `${provider.cli} ${provider.id === 'opencode' ? 'upgrade' : 'update'}` : provider.signIn;
}

/**
 * A refresh button with a spinning icon while looking and an 8-second cooldown afterwards so CLI scans cannot be
 * spammed.
 */
export function RefreshButton({onRefresh, disabled, quiet, label = 'Refresh', accessibilityLabel, style}: {
  onRefresh: () => Promise<unknown> | void;
  disabled?: boolean;
  quiet?: boolean;
  label?: string;
  accessibilityLabel?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [refreshing, setRefreshing] = useState(false);
  const [cooldown, setCooldown] = useState(0);
  const mounted = useRef(true);
  const timer = useRef<ReturnType<typeof setInterval> | null>(null);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (timer.current !== null) { clearInterval(timer.current); timer.current = null; }
    };
  }, []);

  const startCooldown = () => {
    const until = Date.now() + REFRESH_COOLDOWN_MS;
    if (timer.current !== null) clearInterval(timer.current);
    setCooldown(Math.ceil(REFRESH_COOLDOWN_MS / 1000));
    timer.current = setInterval(() => {
      if (!mounted.current) return;
      const left = Math.max(0, Math.ceil((until - Date.now()) / 1000));
      setCooldown(left);
      if (left <= 0 && timer.current !== null) {
        clearInterval(timer.current);
        timer.current = null;
      }
    }, 500);
  };

  const press = () => {
    if (refreshing || cooldown > 0 || disabled) return;
    setRefreshing(true);
    void Promise.resolve().then(() => onRefresh()).finally(() => {
      if (!mounted.current) return;
      setRefreshing(false);
      startCooldown();
    });
  };

  const isDisabled = !!disabled || refreshing || cooldown > 0;
  const text = refreshing ? 'Refreshing…' : cooldown > 0 ? `${label} (${cooldown}s)` : label;
  return <Hoverable accessibilityRole="button" accessibilityLabel={accessibilityLabel ?? text}
    accessibilityState={{disabled: isDisabled}} disabled={isDisabled} onPress={press}
    style={({hovered, pressed}) => [
      styles.refreshBtn,
      !quiet && styles.refreshSecondary,
      hovered && !isDisabled && {backgroundColor: colors.fill},
      pressed && !isDisabled && {opacity: 0.8},
      isDisabled && styles.refreshDisabled,
      style,
    ]}>
    <Spin active={refreshing}><Icon name="refresh" color={colors.text} size={14} /></Spin>
    <SteadyText text={text} labels={[label, 'Refreshing…', `${label} (${Math.ceil(REFRESH_COOLDOWN_MS / 1000)}s)`]} style={styles.refreshLabel} />
  </Hoverable>;
}

const DOING = {installing: 'installing', updating: 'updating', signingIn: 'signing in to', signingOut: 'signing out of'};

type RowProps = {
  provider: Provider; last: boolean; manualUpdate: boolean; onDetails: (id: ProviderId) => void; onOpen?: (id: ProviderId) => void;
} & Omit<ProviderActions, 'onRefresh'>;

function ProviderRowActions({provider, error, manualUpdate, onDetails, onInstall, onUpdate, onSignIn, onCancel}: {error: string | null} & Omit<RowProps, 'last' | 'onOpen' | 'onSignOut' | 'onSubmitCode'>) {
  const styles = useStyles();
  const busy = provider.busy;
  if (busy) {
    const link = busy === 'signingIn' ? provider.link : null;
    return <>
      {link ? <Button label="Open sign-in page" icon="external" quiet onPress={() => openLink(link)} /> : null}
      <Button label="Cancel" style={styles.next} onPress={() => onCancel(provider.id)} accessibilityLabel={`Cancel ${DOING[busy]} ${provider.name}`} />
    </>;
  }
  const details = error ? <Button label="Details" quiet onPress={() => onDetails(provider.id)} accessibilityLabel={`What went wrong with ${provider.name}`} /> : null;
  const next = provider.signedIn
    ? <>
      {/* Signing in to a provider is optional for a CLI that runs free models without one: the dialog has its command. */}
      {provider.freeOnly && !error ? <Button label="Add a provider" quiet onPress={() => onDetails(provider.id)} accessibilityLabel={`Add a provider to ${provider.name}`} /> : null}
      {provider.newer ? <Button label={`Update to ${provider.newer}`} onPress={() => onUpdate(provider.id)} accessibilityLabel={`Update ${provider.name} to ${provider.newer}`} />
        // On Linux an update is the installer run again, which the person can ask for at any time.
        : manualUpdate ? <Button label="Update" quiet onPress={() => onUpdate(provider.id)} accessibilityLabel={`Update ${provider.name}`} /> : null}
    </>
    : !provider.installed ? <Button label="Install" primary style={styles.next} onPress={() => onInstall(provider.id)} accessibilityLabel={`Install ${provider.name}`} />
    : provider.canSignIn ? <Button label="Sign in" primary style={styles.next} onPress={() => onSignIn(provider.id)} accessibilityLabel={`Sign in to ${provider.name}`} />
    // A CLI that signs in only in a terminal: the dialog has its command.
    : <Button label="Sign in…" primary style={styles.next} onPress={() => onDetails(provider.id)} accessibilityLabel={`How to sign in to ${provider.name}`} />;
  return <>{details}{next}</>;
}

/**
 * One CLI: its mark, its name over a dot and a line that say how it stands, and at the right what it needs next. The
 * row is the same height and its name and line are in the same place whatever it says, so nothing moves when a CLI
 * changes. With `onOpen`, the row of an installed CLI is pressed to open its page.
 */
function ProviderRow({provider, last, manualUpdate, onDetails, onOpen, onInstall, onUpdate, onSignIn, onSubmitCode, onCancel}: RowProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [code, setCode] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [copiedCode, setCopiedCode] = useState(false);
  const copyTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => { if (copyTimer.current !== undefined) clearTimeout(copyTimer.current); }, []);
  const busy = provider.busy;
  const signInCode = busy === 'signingIn' ? provider.signInCode : null;
  const waitingForCode = busy === 'signingIn' && provider.needsCode && !signInCode;
  useEffect(() => {
    if (!waitingForCode) { setCode(''); setSubmitting(false); }
  }, [waitingForCode]);
  useEffect(() => {
    if (!signInCode) setCopiedCode(false);
  }, [signInCode]);
  const copySignInCode = () => {
    if (!signInCode) return;
    copyText(signInCode);
    setCopiedCode(true);
    if (copyTimer.current !== undefined) clearTimeout(copyTimer.current);
    copyTimer.current = setTimeout(() => setCopiedCode(false), 1600);
  };
  const submitCode = () => {
    const trimmed = code.trim();
    if (!trimmed || submitting) return;
    setSubmitting(true);
    void onSubmitCode(provider.id, trimmed).then(
      () => { setCode(''); setSubmitting(false); },
      () => { setSubmitting(false); },
    );
  };
  const error = !busy && provider.error ? provider.error.replace(/\s+/g, ' ').trim() : null;
  const connected = !busy && !error && provider.signedIn;
  const line = signInCode ? 'Confirm this code in your browser…'
    : waitingForCode ? 'Finish in your browser, or paste the code below…'
    : busy ? BUSY[busy] : error ?? (provider.signedIn ? `Connected${provider.version ? ` · ${provider.version}` : ''}` : provider.installed ? 'Not signed in' : 'Not installed');
  const opens = provider.installed ? onOpen : undefined;
  const renderRow = (hovered: boolean) => <>
    <View style={styles.mark}><ProviderMark provider={provider.id} size={18} /></View>
    <View style={styles.copy}>
      <Text selectable={false} numberOfLines={1} style={styles.name}>{provider.name}</Text>
      <View style={styles.lineRow}>
        <CircleDot size={7} color={busy ? colors.working : error ? colors.danger : provider.signedIn ? colors.pass : colors.faint} />
        <Text numberOfLines={1} accessibilityRole={error ? 'alert' : undefined} accessibilityLiveRegion="polite"
          style={[styles.line, connected && {color: colors.secondary}, error ? {color: colors.danger} : null]}>{line}</Text>
      </View>
    </View>
    <View style={styles.actions}>
      <ProviderRowActions provider={provider} error={error} manualUpdate={manualUpdate} onDetails={onDetails} onInstall={onInstall} onUpdate={onUpdate} onSignIn={onSignIn} onCancel={onCancel} />
    </View>
    {opens ? <AnimatedChevron hovered={hovered} color={colors.muted} activeColor={colors.text} size={14} /> : null}
  </>;
  return <View style={[styles.providerWrap, last && {borderBottomWidth: 0}]}>
    {opens ? <Hoverable accessibilityRole="button" accessibilityLabel={`${provider.name}: its plugins, connectors and skills`} onPress={() => opens(provider.id)}
      style={state => [styles.provider, state.hovered && {backgroundColor: colors.fill}]}>
      {({hovered}) => renderRow(hovered)}
    </Hoverable>
      : <View style={styles.provider}>{renderRow(false)}</View>}
    {signInCode ? <View style={styles.codeRow}>
      <View style={styles.deviceCodeBox}>
        <Text selectable {...noFocusRing} accessibilityLabel={`Verification code ${signInCode}`} style={styles.deviceCodeText}>{signInCode}</Text>
      </View>
      <Button label={copiedCode ? 'Copied' : 'Copy'} icon={copiedCode ? 'check' : 'copy'} onPress={copySignInCode}
        accessibilityLabel={`Copy verification code for ${provider.name}`} style={styles.codeCopy} />
    </View> : null}
    {waitingForCode ? <View style={styles.codeRow}>
      <SingleLineInput autoFocus value={code} onChangeText={setCode} placeholder="Paste authentication code…"
        accessibilityLabel={`Authentication code for ${provider.name}`}
        autoCorrect={false} autoCapitalize="none" spellCheck={false}
        onSubmitEditing={submitCode} style={styles.codeInput} />
      <Button label={submitting ? 'Submitting…' : 'Submit'} primary disabled={!code.trim() || submitting} onPress={submitCode}
        accessibilityLabel={`Submit authentication code for ${provider.name}`} style={styles.codeSubmit} />
    </View> : null}
  </View>;
}

/**
 * What went wrong with a CLI in full, or how to sign in to one that does so only in a terminal, or to add a provider
 * to one on free models alone, with the command.
 */
function ProviderDetails({provider, computer, onClose}: {provider: Provider; computer?: string; onClose: () => void}) {
  const styles = useStyles();
  const command = terminalCommand(provider);
  // Another computer's CLI signs in on that computer: a terminal here would sign this one in.
  const where = computer ? ` on ${computer}` : '';
  return <Dialog title={provider.name} onClose={onClose} style={styles.details} actions={<Button label="Done" primary onPress={onClose} />}>
    {provider.error ? <Text selectable {...noFocusRing} accessibilityRole="alert" style={styles.detailsError}>{provider.error}</Text> : null}
    <Text style={styles.detailsLead}>{provider.error ? `You can also run this in a terminal${where}:` : `Run this in a terminal${where} and sign in there:`}</Text>
    <CommandBox command={command} onCopy={() => copyText(command)} />
  </Dialog>;
}

export type ProviderActions = {
  /** Looks for the CLIs again; with `updates`, for their newest versions too. */
  onRefresh: (updates?: boolean) => Promise<void> | void;
  onInstall: (id: ProviderId) => void; onUpdate: (id: ProviderId) => void; onSignIn: (id: ProviderId) => void;
  /** Signs out with the CLI's own command: its page asks first. */
  onSignOut: (id: ProviderId) => void;
  /** Sends a browser authentication code to a CLI waiting for one during sign-in. */
  onSubmitCode: (id: ProviderId, code: string) => Promise<void>;
  /** Stops an install, an update, a sign-in or a sign-out. */
  onCancel: (id: ProviderId) => void;
};

/**
 * The CLIs in a framed list, each with what it needs next. The Connect screen and Settings both show it. With
 * `onOpen`, a row opens its CLI's page.
 */
export function ProviderList({providers, computer, manualUpdate = linux, onRefresh, onOpen, ...actions}: {
  providers: Provider[]; onOpen?: (id: ProviderId) => void;
  /** The other computer whose CLIs these are, by name: its terminal is where one signs in. */
  computer?: string;
  /** True when the target computer runs Linux, where signed-in CLIs can always be updated on demand. */
  manualUpdate?: boolean;
} & Omit<ProviderActions, 'onRefresh'> & {onRefresh?: ProviderActions['onRefresh']}) {
  const styles = useStyles();
  const [details, setDetails] = useState<ProviderId | null>(null);
  // A CLI that signs in only in its own terminal is looked at again once the person is back from it: as they close
  // how to, and as they come back to the window with it open.
  const closeDetails = () => { setDetails(null); void onRefresh?.(); };
  useEffect(() => (details && onRefresh ? onReturn(() => { void onRefresh(); }) : undefined), [details, onRefresh]);
  // The dialog goes away with what it was about: an error that cleared, or a sign-in or a provider that took.
  const explained = providers.find(provider => provider.id === details && !provider.busy && (Boolean(provider.error) || !provider.signedIn || provider.freeOnly));
  return <View style={styles.list}>
    {providers.map((provider, index) => <ProviderRow key={provider.id} provider={provider} last={index === providers.length - 1}
      manualUpdate={manualUpdate} onDetails={setDetails} onOpen={onOpen} {...actions} />)}
    {explained ? <ProviderDetails provider={explained} computer={computer} onClose={closeDetails} /> : null}
  </View>;
}

/** The logo, drawn in the theme's ink as crisp vector SVG across macOS, Windows, and web. */
export function Logo({style, color}: {style?: StyleProp<ViewStyle>; color?: string}) {
  const {colors} = useTheme();
  return <View style={style} accessibilityLabel="Umbratic" accessibilityRole="image">
    <Svg width="100%" height="100%" viewBox="0 0 813 1024">
      <Path d={LOGO_PATH} fill={color ?? colors.logo} fillRule="evenodd" />
    </Svg>
  </View>;
}

/** Shown until a CLI is connected: the CLIs, how to connect each, and manual refresh / continue controls. */
export function Connect({providers, computer, manualUpdate, onContinue, ...actions}: {
  providers: Provider[]; computer?: string; manualUpdate?: boolean; onContinue: () => void;
} & ProviderActions) {
  const styles = useStyles();
  const ready = providers.some(provider => provider.signedIn);
  return <ScrollView {...noFocusRing} contentContainerStyle={styles.page} keyboardShouldPersistTaps="handled">
    <View style={styles.column}>
      <Logo style={styles.logo} />
      <Text style={styles.title}>Connect at least one</Text>
      <ProviderList providers={providers} computer={computer} manualUpdate={manualUpdate} {...actions} />
      <View style={styles.connectActions}>
        <RefreshButton onRefresh={() => actions.onRefresh(true)} accessibilityLabel="Refresh coding agents" style={styles.connectRefresh} />
        <Button label="Continue" primary disabled={!ready} onPress={onContinue} style={styles.connectContinue} />
      </View>
    </View>
  </ScrollView>;
}

const useStyles = themed(colors => StyleSheet.create({
  page: {flexGrow: 1, alignItems: 'center', justifyContent: 'center', padding: 32},
  // Wide enough for the longest install command on one line.
  column: {width: 620, maxWidth: '100%', alignItems: 'stretch'},
  logo: {width: 32, height: 40, alignSelf: 'center'},
  title: {fontSize: 20, fontWeight: '600', color: colors.text, textAlign: 'center', marginTop: 18, marginBottom: 22},
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden'},
  // One height for every state: a button coming or going, or a longer line, moves nothing.
  providerWrap: {borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  provider: {flexDirection: 'row', alignItems: 'center', gap: 10, height: 58, paddingHorizontal: 14},
  codeRow: {flexDirection: 'row', alignItems: 'center', gap: 8, paddingLeft: 54, paddingRight: 14, paddingBottom: 12},
  codeInput: {flex: 1, height: 32},
  codeSubmit: {height: 32, minWidth: 76},
  deviceCodeBox: {flex: 1, height: 34, paddingHorizontal: 12, borderRadius: 8, backgroundColor: colors.code,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, justifyContent: 'center'},
  deviceCodeText: {fontFamily: mono, fontSize: 15, fontWeight: '600', letterSpacing: 1.4, color: colors.text},
  codeCopy: {height: 34, minWidth: 84},
  mark: {width: 30, height: 30, borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  copy: {flex: 1, minWidth: 0, gap: 1},
  name: {fontSize: 15, lineHeight: 20, fontWeight: '500', color: colors.text},
  lineRow: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 18},
  line: {flexShrink: 1, fontSize: 13, lineHeight: 18, color: colors.muted},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 6},
  // Install, Sign in and Cancel take each other's place: one width, so the swap moves nothing.
  next: {minWidth: 76},
  details: {width: 460},
  detailsError: {fontSize: 13, lineHeight: 19, color: colors.danger},
  detailsLead: {fontSize: 13, lineHeight: 19, color: colors.secondary, marginBottom: -6},
  refreshBtn: {flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 6, height: 30, minWidth: 114, paddingHorizontal: 12, borderRadius: 8},
  refreshSecondary: {backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  refreshDisabled: {opacity: 0.4},
  refreshLabel: {fontSize: 13, fontWeight: '500', color: colors.text},
  connectActions: {flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 10, marginTop: 22},
  connectRefresh: {height: 34},
  connectContinue: {paddingHorizontal: 22, height: 34},
}));
