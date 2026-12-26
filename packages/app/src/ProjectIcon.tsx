import React, {memo, useId, useMemo} from 'react';
import {StyleSheet, View} from 'react-native';
import Svg, {Defs, LinearGradient, Path, Rect, Stop} from 'react-native-svg';
import {projectArt} from './projectArt';
import type {Project} from './protocol';
import {KeptPicture} from './Thumb';

/** What a seed draws, filling a square of `size` points. */
const Art = memo(function Art({seed, size}: {seed: string; size: number}) {
  const id = `project${useId().replace(/[^a-zA-Z0-9]/g, '')}`;
  const {ground, shapes} = useMemo(() => projectArt(seed), [seed]);
  const turn = (ground.angle * Math.PI) / 180;
  const [x, y] = [Math.cos(turn) / 2, Math.sin(turn) / 2];
  return <Svg width={size} height={size} viewBox="0 0 100 100">
    <Defs>
      <LinearGradient id={id} x1={`${0.5 - x}`} y1={`${0.5 - y}`} x2={`${0.5 + x}`} y2={`${0.5 + y}`}>
        <Stop offset="0" stopColor={ground.from} />
        <Stop offset="1" stopColor={ground.to} />
      </LinearGradient>
    </Defs>
    <Rect x={0} y={0} width={100} height={100} fill={`url(#${id})`} />
    {shapes.map((shape, index) => <Path key={index} d={shape.d} fill={shape.fill} fillOpacity={shape.opacity} />)}
  </Svg>;
});

/** A project's picture: the one the person chose, or the one drawn from its seed. */
export const ProjectIcon = memo(function ProjectIcon({project, size, radius}: {
  project: Pick<Project, 'seed' | 'picture' | 'name'>; size: number; radius: number;
}) {
  return <View pointerEvents="none" style={[styles.icon, {width: size, height: size, borderRadius: radius}]}>
    <Art seed={project.seed} size={size} />
    {project.picture ? <View style={StyleSheet.absoluteFill}><KeptPicture path={project.picture} size={size} /></View> : null}
  </View>;
});

const styles = StyleSheet.create({
  icon: {overflow: 'hidden'},
});
